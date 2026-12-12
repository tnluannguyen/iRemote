param(
  [switch]$HostOnly,
  [switch]$ClientOnly,
  [string]$Label = "",
  [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
function Get-TomlVersion($path, $fallback) {
  if (Test-Path $path) {
    $raw = Get-Content -Raw $path
    $pkgSec = [regex]::Match($raw, '(?ms)^\s*\[(?:workspace\.)?package\]\s*(.*?)(?=^\s*\[|\z)')
    $scope = if ($pkgSec.Success) { $pkgSec.Groups[1].Value } else { $raw }
    $m = [regex]::Match($scope, '(?m)^\s*version\s*=\s*"([^"]+)"')
    if ($m.Success) { return $m.Groups[1].Value }
  }
  return $fallback
}
$cargoToml = Get-Content -Raw (Join-Path $root 'Cargo.toml')
$verMatch = [regex]::Match($cargoToml, '(?m)^\s*version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { throw "Cannot parse workspace version from Cargo.toml" }
$ver = $verMatch.Groups[1].Value
$hostVer = Get-TomlVersion (Join-Path $root 'apps\iremote-desktop\src-host-tauri\Cargo.toml') $ver
$clientVer = Get-TomlVersion (Join-Path $root 'apps\iremote-desktop\src-tauri\Cargo.toml') $ver
$setupVer = Get-TomlVersion (Join-Path $root 'apps\iremote-setup\Cargo.toml') ''
if (-not $ClientOnly -and $setupVer -ne $hostVer) {
  throw "Version mismatch: iremote-setup ($setupVer) != iShine Host ($hostVer)"
}
if (-not $HostOnly -and $setupVer -ne $clientVer) {
  throw "Version mismatch: iremote-setup ($setupVer) != iRemote Client ($clientVer)"
}

if (-not $SkipBuild) {
  Write-Output "=== BUILDING RELEASE BINARIES (host=v$hostVer, client=v$clientVer) ==="
  $desktopDir = Join-Path $root 'apps\iremote-desktop'
  Push-Location $desktopDir
  try {
    if (-not $ClientOnly) {
      & npm.cmd run build:host
      if ($LASTEXITCODE -ne 0) { throw "npm run build:host failed ($LASTEXITCODE)" }
    }
    if (-not $HostOnly) {
      & npm.cmd run build:client
      if ($LASTEXITCODE -ne 0) { throw "npm run build:client failed ($LASTEXITCODE)" }
    }
  } finally {
    Pop-Location
  }

  Push-Location $root
  try {
    if (-not $ClientOnly) {
      & cargo build --release -p vdd-ctl
      if ($LASTEXITCODE -ne 0) { throw "cargo build vdd-ctl failed ($LASTEXITCODE)" }
      & cargo build --release --manifest-path 'apps\iremote-desktop\src-host-tauri\Cargo.toml'
      if ($LASTEXITCODE -ne 0) { throw "cargo build iShine failed ($LASTEXITCODE)" }
    }
    if (-not $HostOnly) {
      & cargo build --release -p iremote-core
      if ($LASTEXITCODE -ne 0) { throw "cargo build iremote-core failed ($LASTEXITCODE)" }
      & cargo build --release --manifest-path 'apps\iremote-desktop\src-tauri\Cargo.toml'
      if ($LASTEXITCODE -ne 0) { throw "cargo build iRemote failed ($LASTEXITCODE)" }
    }
    & cargo build --release --manifest-path 'apps\iremote-setup\Cargo.toml'
    if ($LASTEXITCODE -ne 0) { throw "cargo build iremote-setup failed ($LASTEXITCODE)" }
  } finally {
    Pop-Location
  }
}

$parentDir = Split-Path -Parent $root
$antigravityRoot = if ((Split-Path -Leaf $parentDir) -ieq 'Project') { Split-Path -Parent $parentDir } else { $parentDir }
$dist = Join-Path $antigravityRoot 'Output\iRemote'
$stageRoot = Join-Path $env:TEMP "iremote-stage-$hostVer-$clientVer"
$hostStage = Join-Path $stageRoot 'iShine'
$clientStage = Join-Path $stageRoot 'iRemote'

# Clean temp staging dir before staging fresh build (preserve existing dist files & Android APK)
New-Item -ItemType Directory -Force -Path $dist | Out-Null
if (Test-Path $stageRoot) {
  Get-ChildItem -Path $stageRoot -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object {
    if ($_.Attributes -band [IO.FileAttributes]::ReadOnly) {
      $_.Attributes = $_.Attributes -band (-bnot [IO.FileAttributes]::ReadOnly)
    }
  }
  Remove-Item -Recurse -Force $stageRoot
}
if (-not $ClientOnly) {
  New-Item -ItemType Directory -Force -Path `
    (Join-Path $hostStage 'engine\config'), `
    (Join-Path $hostStage 'engine\assets'), `
    (Join-Path $hostStage 'vdd'), `
    (Join-Path $hostStage 'vigembus'), `
    (Join-Path $hostStage 'redist') | Out-Null
}
if (-not $HostOnly) {
  New-Item -ItemType Directory -Force -Path `
    (Join-Path $clientStage 'engine'), `
    (Join-Path $clientStage 'redist') | Out-Null
}

$wv2Src = Join-Path $root 'vendor\webview2\MicrosoftEdgeWebview2Setup.exe'

if (-not $ClientOnly) {
Write-Output "=== STAGING iShine v$hostVer ==="
Copy-Item (Join-Path $root 'apps\iremote-desktop\src-host-tauri\target\release\iShine.exe') (Join-Path $hostStage 'iShine.exe') -Force
Copy-Item (Join-Path $root 'target\release\vdd-ctl.exe') (Join-Path $hostStage 'engine\vdd-ctl.exe') -Force

$sunSrc = Join-Path $root 'vendor\sunshine\Sunshine'
$sunDst = Join-Path $hostStage 'engine'
Copy-Item (Join-Path $sunSrc 'sunshine.exe') (Join-Path $sunDst 'ishine-host.exe') -Force
Copy-Item (Join-Path $sunSrc 'zlib1.dll') $sunDst -Force
# Copy ONLY required runtime assets (iShineEngine service now runs via vdd-ctl.exe --engine-service)
Copy-Item (Join-Path $sunSrc 'assets\shaders') (Join-Path $sunDst 'assets\shaders') -Recurse -Force
Copy-Item (Join-Path $sunSrc 'assets\desktop.png') (Join-Path $sunDst 'assets\desktop.png') -Force
Copy-Item (Join-Path $sunSrc 'assets\box.png') (Join-Path $sunDst 'assets\box.png') -Force
Copy-Item (Join-Path $root 'THIRD_PARTY_NOTICES.txt') (Join-Path $hostStage 'THIRD_PARTY_NOTICES.txt') -Force

$defaultSunshineConf = @"
sunshine_name = iShine
system_tray = disabled
notify_pre_releases = disabled
origin_web_ui_allowed = pc
hevc_mode = 0
av1_mode = 0
fec_percentage = 20
max_bitrate = 0
qp = 22
min_threads = 2
qsv_preset = veryfast
nvenc_preset = 1
nvenc_twopass = disabled
nvenc_latency_over_power = enabled
nvenc_spatial_aq = disabled
nvenc_vbv_increase = 0
sw_preset = ultrafast
controller = disabled
gamepad = auto
dd_configuration_option = disabled
dd_resolution_option = disabled
dd_refresh_rate_option = disabled
dd_hdr_option = disabled
log_path = C:\Program Files\iShine\logs\sunshine.log
min_log_level = info
"@
[IO.File]::WriteAllText((Join-Path $sunDst 'config\sunshine.conf'), $defaultSunshineConf, [Text.UTF8Encoding]::new($false))

$defaultAppsJson = @"
{
  "env": {},
  "apps": [
    {
      "name": "Desktop",
      "image-path": "desktop.png",
      "prep-cmd": [
        {
          "do": "\"C:\\Program Files\\iShine\\engine\\vdd-ctl.exe\" up",
          "undo": "\"C:\\Program Files\\iShine\\engine\\vdd-ctl.exe\" down",
          "elevated": true
        }
      ]
    }
  ]
}
"@
[IO.File]::WriteAllText((Join-Path $sunDst 'config\apps.json'), $defaultAppsJson, [Text.UTF8Encoding]::new($false))

$defaultVddPolicy = @"
{
  "enabled": true,
  "always_use_virtual_display": false,
  "blank_physical_displays": false,
  "auto_gather_windows": false,
  "width": 1920,
  "height": 1080,
  "refresh_rate": 60,
  "hdr_enabled": false,
  "bit_depth": 8,
  "pinned_gpu": "",
  "vdd_inf_path": "C:\\Program Files\\iShine\\vdd\\MttVDD.inf"
}
"@
[IO.File]::WriteAllText((Join-Path $sunDst 'config\vdd_policy.json'), $defaultVddPolicy, [Text.UTF8Encoding]::new($false))

$vddSrc = Join-Path $root 'vendor\vdd\VirtualDisplayDriver'
$vddDst = Join-Path $hostStage 'vdd'
Copy-Item (Join-Path $vddSrc 'MttVDD.dll') $vddDst -Force
Copy-Item (Join-Path $vddSrc 'MttVDD.inf') $vddDst -Force
Copy-Item (Join-Path $vddSrc 'mttvdd.cat') $vddDst -Force

$defaultVddXml = @"
<?xml version="1.0" encoding="utf-8"?>
<vdd_settings>
    <monitors>
        <count>1</count>
    </monitors>
    <gpu>
        <friendlyname>default</friendlyname>
    </gpu>
    <global>
        <g_refresh_rate>60</g_refresh_rate>
    </global>
    <resolutions>
        <resolution>
            <width>1920</width>
            <height>1080</height>
            <refresh_rate>60</refresh_rate>
        </resolution>
    </resolutions>
    <options>
        <HDRPlus>false</HDRPlus>
        <SDR10bit>false</SDR10bit>
        <CustomEdid>false</CustomEdid>
        <PreventSpoof>false</PreventSpoof>
        <HardwareCursor>true</HardwareCursor>
        <logging>false</logging>
    </options>
</vdd_settings>
"@
[IO.File]::WriteAllText((Join-Path $vddDst 'vdd_settings.xml'), $defaultVddXml, [Text.UTF8Encoding]::new($false))

$vigemSrc = Join-Path $root 'vendor\vigembus\x64'
$vigemDst = Join-Path $hostStage 'vigembus'
foreach ($fn in 'nefconw.exe','ViGEmBus.inf','vigembus.cat','ViGEmBus.sys','LICENSE') {
  Copy-Item (Join-Path $vigemSrc $fn) (Join-Path $vigemDst $fn) -Force
}

Copy-Item $wv2Src (Join-Path $hostStage 'redist\MicrosoftEdgeWebview2Setup.exe') -Force
}

if (-not $HostOnly) {
Write-Output "=== STAGING iRemote v$clientVer ==="
Copy-Item (Join-Path $root 'apps\iremote-desktop\src-tauri\target\release\iRemote.exe') (Join-Path $clientStage 'iRemote.exe') -Force
Copy-Item (Join-Path $root 'target\release\iremote-core.exe') (Join-Path $clientStage 'engine\iremote-core.exe') -Force
Copy-Item (Join-Path $root 'THIRD_PARTY_NOTICES.txt') (Join-Path $clientStage 'THIRD_PARTY_NOTICES.txt') -Force
Copy-Item $wv2Src (Join-Path $clientStage 'redist\MicrosoftEdgeWebview2Setup.exe') -Force

# Copy ONLY verified PE runtime dependencies of iremote-core.exe (exclude unused libplacebo/avformat/gamecontrollerdb/C++ STL CRT)
$mediaSrc = Join-Path $root 'vendor\media-core'
$coreDst = Join-Path $clientStage 'engine'
foreach ($dll in @(
  'avcodec-63.dll',
  'avutil-61.dll',
  'dav1d.dll',
  'swscale-10.dll',
  'SDL3.dll',
  'opus.dll',
  'libcrypto-3-x64.dll',
  'libssl-3-x64.dll',
  'vcruntime140.dll',
  'vcruntime140_1.dll'
)) {
  Copy-Item (Join-Path $mediaSrc $dll) (Join-Path $coreDst $dll) -Force
}
}

Write-Output "=== PACKING x64 SETUP INSTALLERS (host=v$hostVer, client=v$clientVer) ==="
$setupTarget = Join-Path $root 'apps\iremote-setup\target\release'
$packer = Join-Path $setupTarget 'irpk-packer.exe'
$hostStub = Join-Path $setupTarget 'ishine-setup.exe'
$clientStub = Join-Path $setupTarget 'iremote-setup.exe'

$cleanLabel = ($Label -replace '[^A-Za-z0-9._-]', '').Trim('-')
$labelSuffix = if ($cleanLabel) { "-$cleanLabel" } else { "" }
$hostSetupOut = Join-Path $dist "iShine-Setup-$hostVer$labelSuffix-x64.exe"
$clientSetupOut = Join-Path $dist "iRemote-Setup-$clientVer$labelSuffix-x64.exe"

if (-not $ClientOnly) {
  & $packer $hostStub $hostStage $hostSetupOut
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  Get-ChildItem -Path $dist -Filter 'iShine-Setup-*.exe' -File -ErrorAction SilentlyContinue | Where-Object {
    $_.FullName -ne $hostSetupOut -and $_.Name -notmatch '(?i)(^|[-_. ])Stable([-_. ]|$)'
  } | Remove-Item -Force -ErrorAction SilentlyContinue
}

if (-not $HostOnly) {
  & $packer $clientStub $clientStage $clientSetupOut
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  Get-ChildItem -Path $dist -Filter 'iRemote-Setup-*.exe' -File -ErrorAction SilentlyContinue | Where-Object {
    $_.FullName -ne $clientSetupOut -and $_.Name -notmatch '(?i)(^|[-_. ])Stable([-_. ]|$)'
  } | Remove-Item -Force -ErrorAction SilentlyContinue
}

Write-Output '=== VERIFYING PE HEADERS & AUTHENTICODE SIGNATURES ==='
function Check-Pe($path) {
  $b = [IO.File]::ReadAllBytes($path)
  $pe = [BitConverter]::ToInt32($b, 0x3C)
  $mach = [BitConverter]::ToUInt16($b, $pe + 4)
  $subsys = [BitConverter]::ToUInt16($b, $pe + 24 + 68)
  $vi = (Get-Item $path).VersionInfo
  $mb = [Math]::Round($b.Length / 1MB, 2)
  Write-Output ("{0,-28} | {1,5} MB | Arch=0x{2:X4} | Subsys={3} | Ver={4} | Product={5}" -f (Split-Path $path -Leaf), $mb, $mach, $subsys, $vi.FileVersion, $vi.ProductName)
}

if (-not $ClientOnly) {
  Check-Pe (Join-Path $hostStage 'iShine.exe')
  Check-Pe (Join-Path $hostStage 'engine\vdd-ctl.exe')
  Check-Pe $hostSetupOut

  $vddDll = Join-Path $hostStage 'vdd\MttVDD.dll'
  $sig = Get-AuthenticodeSignature $vddDll
  Write-Output ("MttVDD.dll Authenticode: Status={0} | Signer={1}" -f $sig.Status, $sig.SignerCertificate.Subject)
  if ($sig.Status -ne 'Valid') { Write-Error "Invalid Authenticode signature on $vddDll"; exit 1 }
  foreach ($signedPath in @(
    (Join-Path $hostStage 'vigembus\ViGEmBus.sys'),
    (Join-Path $hostStage 'vigembus\vigembus.cat'),
    (Join-Path $hostStage 'vigembus\nefconw.exe'),
    (Join-Path $hostStage 'redist\MicrosoftEdgeWebview2Setup.exe')
  )) {
    $s = Get-AuthenticodeSignature $signedPath
    Write-Output ("{0,-32} Authenticode: Status={1}" -f (Split-Path $signedPath -Leaf), $s.Status)
    if ($s.Status -ne 'Valid') { Write-Error "Invalid Authenticode signature on $signedPath"; exit 1 }
  }
}

if (-not $HostOnly) {
  Check-Pe (Join-Path $clientStage 'iRemote.exe')
  Check-Pe (Join-Path $clientStage 'engine\iremote-core.exe')
  Check-Pe $clientSetupOut
}

$hostDlls = if (-not $ClientOnly) { (Get-ChildItem -Recurse $hostStage -Filter '*.dll').Count } else { 0 }
$clientDlls = if (-not $HostOnly) { (Get-ChildItem -Recurse $clientStage -Filter '*.dll').Count } else { 0 }
Write-Output ("Bundled DLL counts -> iShine: {0} DLLs | iRemote: {1} DLLs" -f $hostDlls, $clientDlls)
Remove-Item -Recurse -Force $stageRoot -ErrorAction SilentlyContinue
Write-Output "=== CLEAN PACKAGING & VERIFICATION COMPLETE (host=v$hostVer, client=v$clientVer) ==="
