$ErrorActionPreference = 'Stop'

$packageName = 'vant'
$version     = $env:ChocolateyPackageVersion
$url64       = "https://github.com/John-Varghese-EH/Vant/releases/download/v$version/Vant_${version}_x64-setup.exe"

$packageArgs = @{
  packageName    = $packageName
  fileType       = 'EXE'
  url64bit       = $url64
  checksum64     = '0000000000000000000000000000000000000000000000000000000000000000'
  checksumType64 = 'sha256'
  silentArgs     = '/S'
  validExitCodes = @(0)
}

Install-ChocolateyPackage @packageArgs
