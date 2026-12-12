param(
    [Parameter(Mandatory=$true)][string]$Portable,
    [string]$Report,
    [string]$Main
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$tauri = Join-Path $root 'src-tauri'
$config = Get-Content (Join-Path $tauri 'tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json
if (!$Main) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { '.build/cargo' }
    if (![IO.Path]::IsPathRooted($target)) { $target = Join-Path $root $target }
    $Main = Join-Path $target 'release/webridge.exe'
}
$expected = @{'WeBridge.exe' = (Resolve-Path $Main).Path}
foreach ($property in $config.bundle.resources.PSObject.Properties) {
    $source = (Resolve-Path (Join-Path $tauri $property.Name)).Path
    $target = $property.Value
    if (Test-Path $source -PathType Container) {
        foreach ($file in Get-ChildItem $source -Recurse -File) {
            if ($file.Extension -eq '.pyc' -or $file.FullName -match '[\\/]__pycache__[\\/]') { continue }
            $relative = $file.FullName.Substring($source.TrimEnd('\','/').Length + 1).Replace('\','/')
            $key = $target.TrimEnd('/') + '/' + $relative
            if ($expected.ContainsKey($key)) { throw "Duplicate resource: $key" }
            $expected[$key] = $file.FullName
        }
    } else { $expected[$target] = $source }
}
$assembly = [Reflection.Assembly]::LoadFile((Resolve-Path $Portable).Path)
$stream = $assembly.GetManifestResourceStream('payload.zip')
if (!$stream) { throw 'Missing payload.zip' }
$zip = New-Object IO.Compression.ZipArchive($stream,[IO.Compression.ZipArchiveMode]::Read)
$sha = [Security.Cryptography.SHA256]::Create()
$rows = @()
$seen = @{}
try {
    foreach ($entry in $zip.Entries) {
        $name = $entry.FullName.Replace('\','/')
        if (!$expected.ContainsKey($name) -or $seen.ContainsKey($name)) { throw "Unexpected or duplicate payload file: $name" }
        $seen[$name] = $true
        $file = $entry.Open()
        try { $hash = [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-','') } finally { $file.Dispose() }
        $sourceHash = (Get-FileHash $expected[$name] -Algorithm SHA256).Hash
        if ($hash -ne $sourceHash) { throw "Hash mismatch: $name" }
        $rows += [pscustomobject]@{path=$name;bytes=$entry.Length;sha256=$hash}
    }
    if ($seen.Count -ne $expected.Count) { throw "Missing payload entries: $($expected.Keys | Where-Object {!$seen.ContainsKey($_)})" }
} finally { $sha.Dispose(); $zip.Dispose(); $stream.Dispose() }
$result = [pscustomobject]@{status='PASS';files=$rows.Count;payload_bytes=($rows | Measure-Object bytes -Sum).Sum;portable_sha256=(Get-FileHash $Portable).Hash;entries=@($rows | Sort-Object path)}
if ($Report) { $result | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 $Report }
$result | ConvertTo-Json -Depth 5
