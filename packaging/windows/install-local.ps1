# Invoked by cargo xtask install-local with the reserved build number and artifact directories.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not ($env:PHOTOCRAFT_VERSION -and $env:PHOTOCRAFT_LOCAL_BUILD -and $env:DIST -and $env:CARGO_TARGET_DIR)) {
  throw 'Run cargo xtask install-local.'
}

function Get-MsiProperty($Object, [string] $Name, [object[]] $Arguments) {
  $Object.GetType().InvokeMember($Name, 'GetProperty', $null, $Object, $Arguments)
}

function Get-PhotoCraftInstallation {
  $installer = New-Object -ComObject WindowsInstaller.Installer
  $policy = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'install-policy.json') | ConvertFrom-Json
  $products = Get-MsiProperty $installer 'RelatedProducts' @("{$($policy.upgradeCode)}")
  $installed = @(foreach ($product in $products) {
    if ((Get-MsiProperty $installer 'ProductState' @($product)) -eq 5) { $product }
  })
  if ($installed.Count -ne 1) {
    throw "Expected one installed PhotoCraft MSI for this account or computer. Found $($installed.Count)."
  }
  $code = $installed[0]
  $scope = Get-MsiProperty $installer 'ProductInfo' @($code, 'AssignmentType')
  if ($scope -notin '0', '1') { throw "Unknown PhotoCraft MSI install scope: $scope" }
  # The app component's key path is the executable, including for non-default folders.
  $exe = Get-MsiProperty $installer 'ComponentPath' @($code, '{A6DE41B7-A80F-4C59-A17E-BB68065BF67E}')
  if (-not $exe -or -not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw 'The registered PhotoCraft executable could not be found.'
  }
  $cachedMsi = Get-MsiProperty $installer 'ProductInfo' @($code, 'LocalPackage')
  $database = $installer.OpenDatabase($cachedMsi, 0)
  $summary = $null; $view = $null; $record = $null
  try {
    $summary = Get-MsiProperty $database 'SummaryInformation' @(0)
    $platform = (Get-MsiProperty $summary 'Property' @(7)) -split ';'
    $view = $database.OpenView('SELECT `Value` FROM `Property` WHERE `Property` = ''PhotocraftVersion''')
    [void]$view.Execute()
    $record = $view.Fetch()
    $version = if ($record) { Get-MsiProperty $record 'StringData' @(1) } else {
      Get-MsiProperty $installer 'ProductInfo' @($code, 'VersionString')
    }
  } finally {
    if ($record) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($record) }
    if ($view) {
      [void]$view.Close()
      [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view)
    }
    if ($summary) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($summary) }
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($database)
  }
  $arch = switch ($platform[0]) {
    Intel { 'x86' }
    x64 { 'x64' }
    Arm64 { 'arm64' }
    default { throw "Unsupported PhotoCraft MSI architecture: $($platform[0])" }
  }
  [pscustomobject]@{ Code = $code; Machine = ($scope -eq '1'); Arch = $arch; Exe = $exe; Version = $version }
}

function Assert-PhotoCraftClosed {
  if (Get-Process -Name photocraft,photocraft-cli -ErrorAction SilentlyContinue) {
    throw 'Save your work and close PhotoCraft and its CLI before replacing the installation.'
  }
}

function Assert-BuildVersion([string] $Cli) {
  $version = & $Cli --version
  $expectedVersion = [regex]::Escape($env:PHOTOCRAFT_VERSION)
  $expectedBuild = [regex]::Escape($env:PHOTOCRAFT_LOCAL_BUILD)
  if ($LASTEXITCODE -ne 0 -or "$version" -cnotmatch "^photocraft-cli $expectedVersion \((?:[0-9a-f]{1,9}, )?$expectedBuild\)$") {
    throw "Expected $($env:PHOTOCRAFT_LOCAL_BUILD) from $Cli --version. Got: $version"
  }
}

$installed = Get-PhotoCraftInstallation
if ([semver]$installed.Version -gt [semver]$env:PHOTOCRAFT_VERSION) {
  throw "Installed PhotoCraft $($installed.Version) is newer than local version $env:PHOTOCRAFT_VERSION."
}
Assert-PhotoCraftClosed
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
  throw 'WiX is required to build the local PhotoCraft MSI. See the Windows setup in docs/releasing.md.'
}
$msi = Join-Path $env:DIST "photocraft-$env:PHOTOCRAFT_VERSION-windows-$($installed.Arch).msi"
$log = Join-Path $env:DIST 'install.log'
try {
  & (Join-Path $PSScriptRoot 'package.ps1') -Arch $installed.Arch -LocalMsi
  if (-not (Test-Path -LiteralPath $msi -PathType Leaf)) { throw 'The local MSI was not created.' }
  $stage = Join-Path $env:CARGO_TARGET_DIR "windows-package\$($installed.Arch)"
  Assert-BuildVersion (Join-Path $stage 'photocraft-cli.exe')
  $current = Get-PhotoCraftInstallation
  if ($current.Code -ne $installed.Code -or $current.Exe -ne $installed.Exe -or
      $current.Machine -ne $installed.Machine -or $current.Version -ne $installed.Version) {
    throw 'The PhotoCraft installation changed during the build. Run the command again.'
  }
  Assert-PhotoCraftClosed
  $folder = Split-Path -Parent $installed.Exe
  $quotedFolder = $folder -replace '(\\+)$', '$1$1'
  $arguments = @('/i', "`"$msi`"", '/quiet', '/norestart', '/log', "`"$log`"",
    "INSTALLFOLDER=`"$quotedFolder`"", 'MSIRESTARTMANAGERCONTROL=Disable')
  $elevation = @{}
  if ($installed.Machine) {
    $arguments += 'ALLUSERS=1'
    $elevation.Verb = 'RunAs'
  }
  $process = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\msiexec.exe') -ArgumentList $arguments -Wait -PassThru @elevation
  switch ($process.ExitCode) {
    0 {
      Assert-BuildVersion (Join-Path $folder 'photocraft-cli.exe')
      Write-Output "Installed PhotoCraft $env:PHOTOCRAFT_LOCAL_BUILD at $folder"
    }
    3010 { throw 'Windows Installer accepted the update. Restart Windows to finish replacing PhotoCraft.' }
    default { throw "Windows Installer exited with code $($process.ExitCode)." }
  }
} catch {
  if (Test-Path -LiteralPath $msi -PathType Leaf) { throw "$_ MSI: $msi. Installer log: $log" }
  throw
}
