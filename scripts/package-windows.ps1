# Package the Windows release artefact for one target triple.
#
#   scripts/package-windows.ps1 -Triple x86_64-pc-windows-msvc -Version 0.1.8 -Dist dist
#
# The PowerShell counterpart of the bash body the other release rows run inline:
# build the target, copy the two binaries into dist/<group>/, execute the
# packaged binary and require it to report the tag, then tar it and write the
# checksum file.
#
# PowerShell has no `set -euo pipefail`, so the two halves of that guarantee are
# written by hand: $ErrorActionPreference = 'Stop' covers cmdlets and providers,
# and $LASTEXITCODE is checked after every native call (the executable and tar),
# because a native command's failure is otherwise just a return value.
#
# Parameters:
#   -Triple  the cargo target triple this runner built
#   -Version the release version, without the leading `v`
#   -Dist    release output directory (default: dist)
param(
  [Parameter(Mandatory = $true)]
  [string]$Triple,

  [Parameter(Mandatory = $true)]
  [string]$Version,

  [string]$Dist = 'dist'
)

$ErrorActionPreference = 'Stop'
# Cmdlet progress rendering is slow enough to dominate a script that moves four
# files; silencing it keeps the release log readable.
$ProgressPreference = 'SilentlyContinue'

function log([string]$Message) { Write-Host "==> $Message" }
function die([string]$Message) {
  [Console]::Error.WriteLine("error: $Message")
  exit 1
}

# The archive name is the string `wayfinder --upgrade` and install.ps1 ask for,
# so an unrecognised triple fails here instead of publishing an asset named
# after the wrong architecture. Only x86_64 is released.
switch ($Triple) {
  'x86_64-pc-windows-msvc' { $Name = 'windows-x86_64' }
  default { die "no release name for triple '$Triple'; this release serves x86_64 only" }
}

New-Item -ItemType Directory -Force -Path $Dist | Out-Null
# Absolute from here on: tar and .NET file APIs resolve relative paths against
# the process working directory, which is not always the directory that called us.
$Dist = (Resolve-Path -LiteralPath $Dist).ProviderPath

# The bash rows build inside their own step; the Windows row has no bash step, so
# the build belongs here. `--target` is passed even when it matches the host, so
# the artefact path below is the same one a cross build would produce.
log "building $Triple"
cargo build --release --locked --target $Triple -p wayfinder -p wayfinder-bench
if ($LASTEXITCODE -ne 0) { die "cargo build failed with exit code $LASTEXITCODE" }

$ReleaseDir = Join-Path 'target' (Join-Path $Triple 'release')
$Binary = Join-Path $ReleaseDir 'wayfinder.exe'
$Bench = Join-Path $ReleaseDir 'wayfinder-bench.exe'
if (-not (Test-Path -LiteralPath $Binary)) { die "$Binary was not built" }
if (-not (Test-Path -LiteralPath $Bench)) { die "$Bench was not built" }

$GroupDir = Join-Path $Dist $Name
New-Item -ItemType Directory -Force -Path $GroupDir | Out-Null
Copy-Item -LiteralPath $Binary -Destination (Join-Path $GroupDir 'wayfinder.exe') -Force
Copy-Item -LiteralPath $Bench -Destination (Join-Path $GroupDir 'wayfinder-bench.exe') -Force

# Defense in depth against the tag/source drift the `verify` job blocks: run the
# exact file the tarball will contain and require it to report the tag. This is
# the executed-artefact check the Linux and macOS rows make in bash; on Windows
# there is no `file` to read an architecture out of, so the binary speaking for
# itself is the whole check.
$Packaged = Join-Path $GroupDir 'wayfinder.exe'
$reported = (& $Packaged --version) -join ' '
if ($LASTEXITCODE -ne 0) {
  die "${Name}: the packaged wayfinder.exe exited with code $LASTEXITCODE"
}
$reported = "$reported".Trim()
if ($reported -ne "wayfinder $Version") {
  die "$Name reported '$reported', expected 'wayfinder $Version'"
}
log "$Name reported: $reported"

$ArchiveName = "wayfinder-$Name.tar.gz"
$Archive = Join-Path $Dist $ArchiveName
# tar ships with Windows 10 and later (bsdtar), so no dependency is added, and
# .tar.gz stays the one archive format every platform publishes: `--upgrade`
# keeps a single code path instead of a Windows branch.
tar -czf $Archive -C $GroupDir wayfinder.exe wayfinder-bench.exe
if ($LASTEXITCODE -ne 0) { die "tar failed with exit code $LASTEXITCODE" }

# `sha256sum` writes `<hex>  <name>` and every other platform publishes exactly
# that, so the Windows checksum file keeps the two spaces and the lowercase hex
# (Get-FileHash returns uppercase).
$hash = (Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash.ToLower()
$Checksum = "$Archive.sha256"
# Written through .NET with a bare LF: `sha256sum -c` on a Linux host would read
# a CRLF line ending as part of the filename and report a mismatch.
[System.IO.File]::WriteAllText($Checksum, "$hash  $ArchiveName`n")

log "packaged $ArchiveName and $Checksum (sha256 $hash)"
