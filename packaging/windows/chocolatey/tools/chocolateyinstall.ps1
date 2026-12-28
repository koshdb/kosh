$ErrorActionPreference = 'Stop'

$packageArgs = @{
  packageName    = $env:ChocolateyPackageName
  fileType       = 'MSI'
  url64bit       = 'https://github.com/koshdb/kosh/releases/download/v0.6.4/Kosh-0.6.4-x86_64.msi'
  checksum64     = 'e83d813525f060d4ebd05a7e59ede0fe174561e871e0ee9bd2560fea0e3c7148'
  checksumType64 = 'sha256'
  silentArgs     = "/qn /norestart /l*v `"$($env:TEMP)\$($env:chocolateyPackageName).$($env:chocolateyPackageVersion).MsiInstall.log`""
  validExitCodes = @(0, 3010, 1641)
}

Install-ChocolateyPackage @packageArgs
