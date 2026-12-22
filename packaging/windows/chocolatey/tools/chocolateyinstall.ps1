$ErrorActionPreference = 'Stop'

$packageArgs = @{
  packageName    = $env:ChocolateyPackageName
  fileType       = 'MSI'
  url64bit       = 'https://github.com/koshdb/kosh/releases/download/v0.6.1/Kosh-0.6.1-x86_64.msi'
  checksum64     = '0e4609d789258ff8da5f8d45fd586e2aea89e9379f0b6840d1ebab4c7aa16308'
  checksumType64 = 'sha256'
  silentArgs     = "/qn /norestart /l*v `"$($env:TEMP)\$($env:chocolateyPackageName).$($env:chocolateyPackageVersion).MsiInstall.log`""
  validExitCodes = @(0, 3010, 1641)
}

Install-ChocolateyPackage @packageArgs
