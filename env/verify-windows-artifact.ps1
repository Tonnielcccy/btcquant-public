# 对项目自己的 PE 文件验证固定身份，只有生产签名才要求公共信任链。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Path,
    [Parameter(Mandatory)][string]$Version,
    [switch]$RequireSignature
)
$ErrorActionPreference = 'Stop'
$file = Get-Item -LiteralPath $Path
$info = $file.VersionInfo
if ($file.Name -cnotin 'BTCQuant.exe','BTCQuant-Setup.exe' -or
    $info.OriginalFilename -cne $file.Name -or $info.ProductName -cne 'BTCQuant' -or
    $info.ProductVersion -cne $Version -or !$info.FileDescription -or
    $info.CompanyName -cne 'BTCQuant contributors') {
    throw "Windows 文件元数据不符 $($file.Name) $($info.ProductName) $($info.ProductVersion)"
}
if ($RequireSignature) {
    $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
    if ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate -or
        $signature.SignerCertificate.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false) -cne 'SignPath Foundation') {
        throw "签名、时间戳或发布者验证失败 $($file.Name)"
    }
}
Write-Host "OK $($file.Name) $Version"
