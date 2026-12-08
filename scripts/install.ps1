# Install the released wayfinder binary for this machine.
#
#   Invoke-RestMethod https://raw.githubusercontent.com/zaterka/wayfinder/main/scripts/install.ps1 | Invoke-Expression
#
# The Windows counterpart of scripts/install.sh: same environment variables, same
# precedence, same next steps, no elevation anywhere. It writes under
# %USERPROFILE%\.local\bin and edits the *user* PATH only.
#
# Nothing here assumes a POSIX shell: no bash, no curl, no shasum, no find. Only
# PowerShell built-ins plus tar.exe, which ships with Windows 10 and later, so
# the script behaves the same from PowerShell, from Windows Terminal, and from a
# Git Bash or MSYS window that wraps powershell.exe.
#
# Environment:
#   WAYFINDER_REPO        GitHub repository to download from (default: zaterka/wayfinder)
#   WAYFINDER_VERSION     release tag to install (default: latest)
#   WAYFINDER_INSTALL_DIR directory to install into (default: %USERPROFILE%\.local\bin)
#   WAYFINDER_BASE_URL    release host override, for mirrors and tests
$ErrorActionPreference = 'Stop'
# Invoke-WebRequest renders a progress bar per received block that costs far more
# than the download itself; silencing it is the standard fix.
$ProgressPreference = 'SilentlyContinue'

# log/die mirror install.sh so both installers read and fail the same way.
function log([string]$Message) { Write-Host "==> $Message" }
function die([string]$Message) {
  [Console]::Error.WriteLine("error: $Message")
  exit 1
}

# install.sh uses ${VAR:-default}, which also treats an empty value as unset;
# match that rather than only testing for a missing variable.
function env-or([string]$Name, [string]$Default) {
  $value = [Environment]::GetEnvironmentVariable($Name)
  if ([string]::IsNullOrWhiteSpace($value)) { return $Default }
  return $value.Trim()
}

$Repo = env-or 'WAYFINDER_REPO' 'zaterka/wayfinder'
$Version = env-or 'WAYFINDER_VERSION' ''
# GetFolderPath is the reliable source of the profile directory on every account
# type; `$env:USERPROFILE` is absent on some service and locked-down accounts,
# and Join-Path against a null path fails under $ErrorActionPreference = 'Stop'.
# The environment variable is only the fallback.
$ProfileDir = [Environment]::GetFolderPath('UserProfile')
if (-not $ProfileDir) { $ProfileDir = $env:USERPROFILE }
$InstallDir = env-or 'WAYFINDER_INSTALL_DIR' (Join-Path $ProfileDir '.local\bin')
$BaseUrl = env-or 'WAYFINDER_BASE_URL' "https://github.com/$Repo/releases"

# Only x86_64 is released; say so instead of handing an ARM64 machine an x64
# binary that Windows would quietly run through emulation. A 32-bit host reports
# its real architecture in PROCESSOR_ARCHITEW6432, so that one wins when set.
$Arch = $env:PROCESSOR_ARCHITEW6432
if (-not $Arch) { $Arch = $env:PROCESSOR_ARCHITECTURE }
if ($Arch -and $Arch -ne 'AMD64') {
  die "no prebuilt binary for $Arch; this release serves x86_64 only:
  cargo install --git https://github.com/$Repo wayfinder"
}

$Asset = 'wayfinder-windows-x86_64.tar.gz'
if ($Version) {
  $Url = "$BaseUrl/download/$Version/$Asset"
} else {
  $Url = "$BaseUrl/latest/download/$Asset"
}

# A GUID temp directory, not $PSScriptRoot: under `Invoke-Expression` there is no
# script file to resolve a directory from, and the install must not litter the
# caller's working directory.
$WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("wayfinder-install-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
try {
  $ArchivePath = Join-Path $WorkDir $Asset
  log "downloading $Asset"
  try {
    Invoke-WebRequest -Uri $Url -OutFile $ArchivePath -UseBasicParsing
  } catch {
    die "could not download $Url
$($_.Exception.Message)
Either the release does not publish this platform yet, or there is no release:
  cargo install --git https://github.com/$Repo wayfinder"
  }
  if (-not (Test-Path -LiteralPath $ArchivePath)) { die "could not download $Url (no file was written)" }

  # Verify the release checksum when one was published beside the asset, exactly
  # as install.sh treats a missing .sha256 as "nothing to verify against".
  $ChecksumPath = "${ArchivePath}.sha256"
  $haveChecksum = $true
  try {
    Invoke-WebRequest -Uri "${Url}.sha256" -OutFile $ChecksumPath -UseBasicParsing
  } catch {
    $haveChecksum = $false
    Remove-Item -LiteralPath $ChecksumPath -Force -ErrorAction SilentlyContinue
  }
  if ($haveChecksum) {
    log 'verifying checksum'
    # `sha256sum -c` format: `<hex>  <name>`. The first token is the digest, and
    # Get-FileHash returns uppercase while the published file is lowercase, so
    # both sides are lowercased instead of compared case-sensitively.
    $raw = Get-Content -LiteralPath $ChecksumPath -Raw
    $tokens = @()
    if ($raw) { $tokens = @($raw -split '\s+' | Where-Object { $_ }) }
    if ($tokens.Count -lt 1) { die "the checksum file for $Asset held no digest" }
    $expected = $tokens[0].ToLower()
    $actual = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) { die "checksum mismatch for $Asset`n  expected $expected`n  actual   $actual" }
  }

  log 'unpacking'
  tar -xzf $ArchivePath -C $WorkDir
  if ($LASTEXITCODE -ne 0) { die "tar failed with exit code $LASTEXITCODE" }

  New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
  $installed = 0
  foreach ($binary in 'wayfinder.exe', 'wayfinder-bench.exe') {
    $found = Get-ChildItem -LiteralPath $WorkDir -Recurse -Depth 2 -Filter $binary -File |
      Select-Object -First 1
    if (-not $found) { continue }
    Copy-Item -LiteralPath $found.FullName -Destination (Join-Path $InstallDir $binary) -Force
    $installed++
  }
  if ($installed -lt 1) { die 'the archive contained no wayfinder binary' }

  log "installed into $InstallDir"

  # User PATH only. The machine PATH lives in HKLM and would need elevation, and
  # a per-user install must not touch it. Appended only when absent, and compared
  # case-insensitively with trailing backslashes ignored, because Windows paths
  # are case-insensitive and a repeated install would otherwise grow the list
  # every time.
  #
  # The read and the write go through the registry, not through
  # [Environment]::GetEnvironmentVariable/SetEnvironmentVariable:
  #   - the user Path value is normally REG_EXPAND_SZ, and SetEnvironmentVariable
  #     writes a plain string, which would stop every %VAR% entry elsewhere in
  #     the user PATH from expanding — silently breaking other tooling;
  #   - each existing entry is expanded before the comparison, so an entry stored
  #     as `%USERPROFILE%\.local\bin` matches the expanded install directory and
  #     a repeated install does not append a second copy.
  $EnvKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
  if (-not $EnvKey) {
    # A profile with no Environment key at all: create it so the write below has
    # somewhere to go. CreateSubKey either returns the key or throws.
    $EnvKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey(
      'Environment',
      [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubKey
    )
  }
  try {
    # DoNotExpandEnvironmentNames keeps %VAR% entries verbatim for the rewrite;
    # the expanded form is only used for the comparison.
    $stored = $EnvKey.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $entries = @()
    if ($stored) { $entries = @([string]$stored -split ';' | Where-Object { $_ }) }
    $present = $false
    foreach ($entry in $entries) {
      $expanded = [Environment]::ExpandEnvironmentVariables($entry)
      if ($expanded.TrimEnd('\') -eq $InstallDir.TrimEnd('\')) { $present = $true; break }
    }
    if (-not $present) {
      # The original entries are rewritten verbatim (they still expand at logon);
      # only the new absolute path is appended, and the value keeps its
      # REG_EXPAND_SZ kind.
      $joined = ($entries + $InstallDir) -join ';'
      $EnvKey.SetValue('Path', $joined, [Microsoft.Win32.RegistryValueKind]::ExpandString)
      log "added $InstallDir to your user PATH"
      Write-Host 'Open a new terminal for it to take effect.'
      # [Environment]::SetEnvironmentVariable broadcast WM_SETTINGCHANGE so
      # Explorer — which spawns new terminals — picks the change up without a
      # logoff. The registry write above does not broadcast, so do it by hand.
      # Best effort: a machine that refuses the message still ends up with the
      # correct registry value.
      try {
        Add-Type -Namespace Wayfinder.Install -Name Native -MemberDefinition @'
          [System.Runtime.InteropServices.DllImport("user32.dll", SetLastError = true, CharSet = System.Runtime.InteropServices.CharSet.Auto)]
          public static extern System.IntPtr SendMessageTimeout(System.IntPtr hWnd, uint Msg, System.IntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out System.IntPtr lpdwResult);
'@
        $broadcastResult = [IntPtr]::Zero
        # HWND_BROADCAST (0xffff), WM_SETTINGCHANGE (0x1a), SMTO_ABORTIFHUNG (0x2).
        [Wayfinder.Install.Native]::SendMessageTimeout([IntPtr]0xffff, 0x1a, [IntPtr]::Zero, 'Environment', 2, 5000, [ref]$broadcastResult) | Out-Null
      } catch {
        Write-Warning 'could not announce the PATH change; sign out and back in if a new terminal does not find wayfinder'
      }
    }
  } finally {
    if ($EnvKey) { $EnvKey.Dispose() }
  }

  # The plan's smoke test: the binary the PATH now resolves to is the one this
  # script just wrote, so ask it what it is. A non-zero exit is reported but not
  # fatal: the archive is already checksum-verified, so a failure here is this
  # machine refusing an unsigned binary (SmartScreen, antivirus, WDAC), which is
  # a policy answer the user has to act on, not an install failure to roll back.
  $Installed = Join-Path $InstallDir 'wayfinder.exe'
  if (Test-Path -LiteralPath $Installed) {
    $reported = (& $Installed --version) -join ' '
    if ($LASTEXITCODE -ne 0) {
      Write-Warning "wayfinder is installed but '$reported' (exit $LASTEXITCODE); it may be blocked by policy"
    } else {
      log "$reported"
    }
  }
} finally {
  Remove-Item -LiteralPath $WorkDir -Recurse -Force -ErrorAction SilentlyContinue
}

# Same next steps as install.sh, down to the wording. The `&&` chain lives inside
# a string, so it is inert text on Windows PowerShell 5.1 and a real chain in
# PowerShell 7 and cmd alike.
Write-Host ''
Write-Host 'Next:'
Write-Host '  wayfinder init && wayfinder seed --structure && wayfinder install claude'
