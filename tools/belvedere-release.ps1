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

$exclude = @('logs', 'data', 'sauvegardes-backup', 'settings-backup', '.launcher-start.lock', 'game-dir.txt', 'kyzar.ini', 'options.ini', 'actualites.txt', '.gitattributes', '.gitignore', 'configure.cmd', 'launcher.cmd', 'series-s.cmd', 'series-x.cmd', 'ps5-pro.cmd', 'high-end-pc.cmd', 'BUILD.txt', 'README.txt', 'README.md', 'SHA256SUMS.txt', 'Belvedere.exe.bak', 'Belvedere.exe.old', 'rp-server.exe.bak', 'personnages.txt', 'comptes.txt', 'staff.txt', 'whitelist.txt', 'bans.txt', 'regles.txt', 'serveur.ini', 'serveur.log', 'horloge.txt', 'rp-server.exe.old', 'annonces.txt', 'profils.txt', 'evenements.txt', 'sauvegardes')
$binExclude = @('larp.exe.bak-trace', 'larp.exe.orig', 'rp.ini', 'env.ini', 'larp.exe.bak', 'rp-id.txt', 'larp.exe.old', 'larp-znver5.exe')

$dist = Join-Path $repo "dist"
New-Item -ItemType Directory -Force $dist | Out-Null

Copy-Item (Join-Path $repo "target\release\larp.exe") (Join-Path $Universal "bin\larp.exe") -Force
Copy-Item (Join-Path $repo "target\release\rp-server.exe") (Join-Path $Universal "rp-server.exe") -Force
Set-Content (Join-Path $Universal "bin\version.json") "{`"version`": `"$Version`"}" -Encoding ascii

$launcher = Join-Path $dist "Belvedere.exe"
Copy-Item (Join-Path $Universal "Belvedere.exe") $launcher -Force
$zip = Join-Path $dist "belvedere-runtime-$Version.zip"
if (Test-Path $zip) { Remove-Item $zip -Force -Confirm:$false }
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::Open($zip, 'Create')
try {
    $files = Get-ChildItem $Universal -Force | Where-Object { $exclude -notcontains $_.Name -and $_.Name -ne 'Belvedere.exe' } | ForEach-Object {
        if ($_.PSIsContainer) { Get-ChildItem $_.FullName -Recurse -File -Force } else { $_ }
    }
    foreach ($file in $files) {
        $rel = $file.FullName.Substring("$Universal".Length + 1).Replace('\', '/')
        if ($rel -match '^bin/(.+)$' -and $binExclude -contains $Matches[1]) { continue }
        if ($rel -match '^(LICENSE|THIRD-PARTY)') { $rel = "licences/$rel" }
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file.FullName, $rel, 'Optimal')
    }
}
finally { $archive.Dispose() }
$sums = Join-Path $dist "SHA256SUMS.txt"
($launcher, $zip | ForEach-Object { "$((Get-FileHash $_ -Algorithm SHA256).Hash.ToLower())  $(Split-Path $_ -Leaf)" }) | Set-Content $sums -Encoding ascii

$ErrorActionPreference = 'Continue'
git -C $repo tag $Version
git -C $repo push -q origin $Version
gh release create $Version $launcher $zip $sums --title "Belvedere $Version" --notes "## Installer`n`n1. Télécharge **Belvedere.exe** ci-dessous (rien d'autre).`n2. Lance-le : au premier démarrage il installe le jeu tout seul, puis se met à jour à chaque nouvelle version.`n`n``belvedere-runtime-$Version.zip`` est téléchargé automatiquement par le launcher, inutile de le prendre.`n`n$Notes"
