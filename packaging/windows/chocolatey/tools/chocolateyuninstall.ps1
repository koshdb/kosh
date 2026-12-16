$ErrorActionPreference = 'Stop'

$packageSearch = 'Kosh'
Get-ItemProperty -Path @(
  'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
  'HKLM:\Software\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
) -ErrorAction SilentlyContinue |
  Where-Object { $_.DisplayName -eq $packageSearch } |
  ForEach-Object {
    Uninstall-ChocolateyPackage `
      -PackageName $env:ChocolateyPackageName `
      -FileType 'MSI' `
      -SilentArgs "$($_.PSChildName) /qn /norestart" `
      -ValidExitCodes @(0, 3010, 1605, 1614, 1641)
  }
