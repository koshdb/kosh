$ErrorActionPreference = 'Stop'

$packageArgs = @{
  packageName    = $env:ChocolateyPackageName
  fileType       = 'MSI'
  url64bit       = 'https://github.com/koshdb/kosh/releases/download/v0.6.2/Kosh-0.6.2-x86_64.msi'
  checksum64     = 'ec0ea95e0ad941b2970ee5e75d79b8da322e0b5998baba20ca973221248a8528'
  checksumType64 = 'sha256'
  silentArgs     = "/qn /norestart /l*v `"$($env:TEMP)\$($env:chocolateyPackageName).$($env:chocolateyPackageVersion).MsiInstall.log`""
  validExitCodes = @(0, 3010, 1641)
}

Install-ChocolateyPackage @packageArgs
