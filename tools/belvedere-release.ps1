param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Notes = "",
    [string]$Universal = (Join-Path $PSScriptRoot "..\..\larp-more-better-v0.6.2-universal")
)
$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
$Universal = Resolve-Path $Universal

Push-Location $repo
cmd /c "cargo build -q --release -p larp -p rp-server 2>nul"
if ($LASTEXITCODE) { throw "cargo build failed" }
Pop-Location

$exclude = @('logs', 'data', 'sauvegardes-backup', 'settings-backup', '.launcher-start.lock', 'game-dir.txt', 'kyzar.ini', 'options.ini', 'actualites.txt', '.gitattributes', '.gitignore')
$binExclude = @('larp.exe.bak-trace', 'larp.exe.orig', 'rp.ini', 'env.ini')

$dist = Join-Path $repo "dist"
$stage = Join-Path $dist "Belvedere-$Version"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force -Confirm:$false }
New-Item -ItemType Directory -Force $stage | Out-Null

Get-ChildItem $Universal -Force | Where-Object { $exclude -notcontains $_.Name } | ForEach-Object {
    Copy-Item $_.FullName (Join-Path $stage $_.Name) -Recurse -Force
}
$binExclude | ForEach-Object { Remove-Item (Join-Path $stage "bin\$_") -Force -ErrorAction SilentlyContinue }
Copy-Item (Join-Path $repo "target\release\larp.exe") (Join-Path $stage "bin\larp.exe") -Force
Copy-Item (Join-Path $repo "target\release\rp-server.exe") (Join-Path $stage "rp-server.exe") -Force
Set-Content (Join-Path $stage "bin\version.json") "{`"version`": `"$Version`"}" -Encoding ascii

$zip = Join-Path $dist "Belvedere-$Version-win64.zip"
if (Test-Path $zip) { Remove-Item $zip -Force -Confirm:$false }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal
$sums = Join-Path $dist "SHA256SUMS.txt"
"$((Get-FileHash $zip -Algorithm SHA256).Hash.ToLower())  $(Split-Path $zip -Leaf)" | Set-Content $sums -Encoding ascii

$ErrorActionPreference = 'Continue'
git -C $repo tag $Version
git -C $repo push -q origin $Version
gh release create $Version $zip $sums --title "Belvedere $Version" --notes $Notes
