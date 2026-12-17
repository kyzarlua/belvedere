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

$exclude = @('logs', 'data', 'sauvegardes-backup', 'settings-backup', '.launcher-start.lock', 'game-dir.txt', 'kyzar.ini', 'options.ini', 'actualites.txt', '.gitattributes', '.gitignore', 'configure.cmd', 'launcher.cmd', 'series-s.cmd', 'series-x.cmd', 'ps5-pro.cmd', 'high-end-pc.cmd', 'BUILD.txt', 'README.txt', 'README.md', 'SHA256SUMS.txt')
$binExclude = @('larp.exe.bak-trace', 'larp.exe.orig', 'rp.ini', 'env.ini')

$dist = Join-Path $repo "dist"
New-Item -ItemType Directory -Force $dist | Out-Null

Copy-Item (Join-Path $repo "target\release\larp.exe") (Join-Path $Universal "bin\larp.exe") -Force
Copy-Item (Join-Path $repo "target\release\rp-server.exe") (Join-Path $Universal "rp-server.exe") -Force
Set-Content (Join-Path $Universal "bin\version.json") "{`"version`": `"$Version`"}" -Encoding ascii

$zip = Join-Path $dist "Belvedere-$Version-win64.zip"
if (Test-Path $zip) { Remove-Item $zip -Force -Confirm:$false }
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::Open($zip, 'Create')
try {
    $files = Get-ChildItem $Universal -Force | Where-Object { $exclude -notcontains $_.Name } | ForEach-Object {
        if ($_.PSIsContainer) { Get-ChildItem $_.FullName -Recurse -File -Force } else { $_ }
    }
    foreach ($file in $files) {
        $rel = $file.FullName.Substring("$Universal".Length + 1).Replace('\', '/')
        if ($rel -match '^bin/(.+)$' -and $binExclude -contains $Matches[1]) { continue }
        if ($rel -match '^(LICENSE|THIRD-PARTY)') { $rel = "licences/$rel" }
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file.FullName, "Belvedere/$rel", 'Optimal')
    }
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, (Join-Path $PSScriptRoot "release\LISEZ-MOI.txt"), "Belvedere/LISEZ-MOI.txt", 'Optimal')
}
finally { $archive.Dispose() }
$sums = Join-Path $dist "SHA256SUMS.txt"
"$((Get-FileHash $zip -Algorithm SHA256).Hash.ToLower())  $(Split-Path $zip -Leaf)" | Set-Content $sums -Encoding ascii

$ErrorActionPreference = 'Continue'
git -C $repo tag $Version
git -C $repo push -q origin $Version
gh release create $Version $zip $sums --title "Belvedere $Version" --notes "## Installer`n`n1. Télécharge **Belvedere-$Version-win64.zip** ci-dessous (pas « Source code »).`n2. Clic droit sur le zip > Extraire tout.`n3. Ouvre le dossier ``Belvedere`` et lance **Belvedere.exe**.`n`n$Notes"
