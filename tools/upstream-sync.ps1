param([switch]$Release)
$ErrorActionPreference = 'Stop'
$upstream = 'larp-more-better/larp-more-better'
$repo = Split-Path $PSScriptRoot -Parent
$stateFile = Join-Path $repo 'UPSTREAM'
$tag, $sha = (Get-Content $stateFile -Raw).Trim() -split ' '
$latest = gh release view -R $upstream --json tagName -q .tagName
if ($latest -eq $tag) {
    Write-Host "larp deja a jour ($tag)"
    return
}
$newSha = gh api "repos/$upstream/commits/$latest" -q .sha
$patch = Join-Path $env:TEMP "larp-$latest.patch"
$gh = (Get-Command gh).Source
Start-Process $gh -ArgumentList @('api', '-H', 'Accept: application/vnd.github.diff', "repos/$upstream/compare/$sha...$newSha") -RedirectStandardOutput $patch -NoNewWindow -Wait
$skip = @('--exclude=launcher/*', '--exclude=README.md')
git -C $repo apply --check @skip $patch 2>$null
if ($LASTEXITCODE -ne 0) {
    git -C $repo apply --reject @skip $patch
    Write-Host "Conflits avec nos modifs : regle les fichiers .rej puis relance" -ForegroundColor Yellow
    exit 1
}
git -C $repo apply --index @skip $patch
Set-Content $stateFile "$latest $newSha" -Encoding ascii
cargo build -q --release -p larp -p rp-server
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
git -C $repo add UPSTREAM
git -C $repo commit -q -m "larp: mise a jour $tag vers $latest"
Write-Host "larp mis a jour : $tag -> $latest"
if ($Release) {
    $last = gh release view -R kyzarlua/belvedere --json tagName -q .tagName
    $parts = $last.TrimStart('v').Split('.')
    $next = "v$($parts[0]).$($parts[1]).$([int]$parts[2] + 1)"
    & (Join-Path $PSScriptRoot 'belvedere-release.ps1') -Version $next -Notes "Moteur larp $latest."
    git -C $repo push -q origin HEAD:main
}
