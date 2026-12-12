# Audit the packaged files without installing the application.
param(
    [Parameter(Mandatory=$true)][string]$Installer,
    [Parameter(Mandatory=$true)][string]$PortableReport,
    [Parameter(Mandatory=$true)][string]$SevenZip,
    [Parameter(Mandatory=$true)][string]$Report,
    [string]$Main
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$installerPath = (Resolve-Path $Installer).Path
$portable = Get-Content $PortableReport -Raw -Encoding UTF8 | ConvertFrom-Json
if ($portable.status -ne 'PASS') { throw 'Portable reference audit did not pass' }
if (!$Main) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { '.build/cargo' }
    if (![IO.Path]::IsPathRooted($target)) { $target = Join-Path $root $target }
    $Main = Join-Path $target 'release/webridge.exe'
}
$mainPath = (Resolve-Path $Main).Path
$reference = $portable.entries | Where-Object { $_.path -ieq 'WeBridge.exe' }
if ((Get-FileHash $mainPath -Algorithm SHA256).Hash -ne $reference.sha256) { throw 'Release binary differs from portable reference' }
# Tauri's NSIS bundler changes only the bundle-type marker.
$bytes = [IO.File]::ReadAllBytes($mainPath)
$marker = '__TAURI_BUNDLE_TYPE_VAR_UNK'
$ascii = [Text.Encoding]::ASCII.GetString($bytes)
$offset = $ascii.IndexOf($marker, [StringComparison]::Ordinal)
if ($offset -lt 0 -or $ascii.IndexOf($marker, $offset + 1, [StringComparison]::Ordinal) -ge 0) { throw 'Expected exactly one Tauri bundle marker' }
$offset += $marker.Length - 3
[Array]::Copy([Text.Encoding]::ASCII.GetBytes('NSS'), 0, $bytes, $offset, 3)
$sha = [Security.Cryptography.SHA256]::Create()
try { $mainHash = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-','') } finally { $sha.Dispose() }
$folder = Join-Path ([IO.Path]::GetTempPath()) ('webridge-nsis-audit-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $folder | Out-Null
try {
    & $SevenZip x -y "-o$folder" $installerPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'NSIS archive extraction failed (full 7-Zip with NSIS support required)' }
    $rows = @()
    foreach ($entry in $portable.entries) {
        $file = Join-Path $folder $entry.path
        $expected = if ($entry.path -ieq 'WeBridge.exe') { $mainHash } else { $entry.sha256 }
        $hash = (Get-FileHash $file -Algorithm SHA256).Hash
        if ($hash -ne $expected -or (Get-Item $file).Length -ne $entry.bytes) { throw "Payload mismatch: $($entry.path)" }
        $rows += [pscustomobject]@{path=$entry.path;bytes=$entry.bytes;sha256=$hash;matches=$true}
    }
    $other = @(Get-ChildItem $folder -Recurse -File | ForEach-Object { $_.FullName.Substring($folder.Length+1).Replace('\','/') } | Where-Object { $_ -notin $portable.entries.path })
    $unexpected = @($other | Where-Object { $_ -ne 'uninstall.exe' -and $_ -notlike '$PLUGINSDIR/*' })
    if ($unexpected.Count) { throw "Unexpected files: $unexpected" }
    $result = [pscustomobject]@{
        status='PASS';product_files=$rows.Count;installer_files=$other.Count
        installer_sha256=(Get-FileHash $installerPath -Algorithm SHA256).Hash
        entries=$rows;installer_entries=$other
        main_bundle_marker=@{offset=$offset;before='UNK';after='NSS';bytes_changed=3}
    }
    $result | ConvertTo-Json -Depth 6 | Set-Content $Report -Encoding UTF8
    $result | Select-Object status,product_files,installer_files,installer_sha256 | Format-List
} finally { Remove-Item -LiteralPath $folder -Recurse -Force }
