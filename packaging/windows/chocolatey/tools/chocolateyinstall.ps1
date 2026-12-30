$ErrorActionPreference = 'Stop'

$packageArgs = @{
  packageName    = $env:ChocolateyPackageName
  fileType       = 'MSI'
  url64bit       = 'https://github.com/koshdb/kosh/releases/download/v0.6.5/Kosh-0.6.5-x86_64.msi'
  checksum64     = '0bf317bee4f9c8deb259096b3bb2d0beba16f732e24a28bc3b3b44dc240cf67c'
  checksumType64 = 'sha256'
  silentArgs     = "/qn /norestart /l*v `"$($env:TEMP)\$($env:chocolateyPackageName).$($env:chocolateyPackageVersion).MsiInstall.log`""
  validExitCodes = @(0, 3010, 1641)
}

Install-ChocolateyPackage @packageArgs
