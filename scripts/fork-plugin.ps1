param(
    [Parameter(Mandatory = $true)][string]$Source,   # e.g. plugins/bxtrxyxl/khs-stereo
    [Parameter(Mandatory = $true)][string]$As,       # new plugin name, e.g. khs-stereo-wide
    [string]$Me = ""                                 # GitHub username; default = git config user.name
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $Me) { $Me = (git config user.name).Trim() }
if (-not $Me) { throw "Cannot detect GitHub username: set git config user.name or pass -Me." }
$Me = $Me.ToLowerInvariant()

if ($Source -notmatch '^plugins/([^/]+)/([^/]+)$') { throw "Source must look like plugins/<author>/<plugin>" }
$srcAuthor = $Matches[1].ToLowerInvariant()
$srcName = $Matches[2]
if ($srcAuthor -eq $Me) { throw "Source plugin already belongs to $Me; copy it manually or pick another plugin." }
if ($As -notmatch '^[a-z0-9][a-z0-9-]*$') { throw "-As must be a lowercase kebab-case slug." }

$srcDir = Join-Path $root "plugins/$srcAuthor/$srcName"
$dstDir = Join-Path $root "plugins/$Me/$As"
if (-not (Test-Path -LiteralPath $srcDir)) { throw "Source not found: $srcDir" }
if (Test-Path -LiteralPath $dstDir) { throw "Destination already exists: $dstDir" }

New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dstDir) | Out-Null
Copy-Item -LiteralPath $srcDir -Destination $dstDir -Recurse -Force

$crateName = $As
$structBase = (($As -split '-') | ForEach-Object { if ($_) { $_.Substring(0,1).ToUpper() + $_.Substring(1) } }) -join ''
$clapId = "com.$Me.studio.$As"

# 1) Cargo.toml: rename package, description, fork metadata
$cargoPath = Join-Path $dstDir 'Cargo.toml'
$cargo = Get-Content -Raw -Encoding UTF8 $cargoPath
$cargo = [regex]::Replace($cargo, '(?m)^name\s*=\s*"[^"]+"', "name = `"$crateName`"")
$cargo = [regex]::Replace($cargo, '(?m)^description\s*=\s*"[^"]*"', "description = `"Fork of $srcAuthor/$srcName, maintained by $Me`"")
if ($cargo -notmatch 'forked_from') {
    $cargo = $cargo -replace '(?m)^(\[package\]\s*\r?\n)', "`$1forked_from = `"$srcAuthor/$srcName`"`n"
}
Set-Content -Encoding UTF8 -NoNewline $cargoPath $cargo

# 2) Rust sources: rename crate identifiers, CLAP IDs, vendor, author; add fork metadata
$rsFiles = Get-ChildItem -LiteralPath (Join-Path $dstDir 'src') -Recurse -Filter *.rs
foreach ($f in $rsFiles) {
    $t = Get-Content -Raw -Encoding UTF8 $f.FullName
    $t = $t -replace 'com\.[a-z0-9-]+\.studio\.[a-z0-9-]+', $clapId
    $t = $t -replace '"[^"]*\.studio\.[a-z0-9-]+"', "`"$clapId`""
    $t = $t -replace 'vendor:\s*"[^"]*"', "vendor: `"$Me`""
    if ($t -notmatch 'FORK_OF') {
        $t = "// FORK_OF: $srcAuthor/$srcName (original author: $srcAuthor)\n" + $t
    }
    Set-Content -Encoding UTF8 -NoNewline $f.FullName $t
}

# 3) UI footer: add FORK badge props (PluginFooter already supports forked / fork-origin)
$slintFiles = Get-ChildItem -LiteralPath (Join-Path $dstDir 'ui') -Recurse -Filter *.slint -ErrorAction SilentlyContinue
foreach ($f in $slintFiles) {
    $t = Get-Content -Raw -Encoding UTF8 $f.FullName
    $t = $t -replace 'forked:\s*false', 'forked: true'
    if ($t -notmatch 'forked:') {
        $t = $t -replace 'PluginFooter\s*\{', "PluginFooter {`n                forked: true;`n                fork-origin: `"$srcAuthor/$srcName`";"
    }
    $t = $t -replace 'fork-origin:\s*"[^"]*"', "fork-origin: `"$srcAuthor/$srcName`""
    Set-Content -Encoding UTF8 -NoNewline $f.FullName $t
}

# 4) Register the fork in crates/bundle-entry
$entry = Join-Path $root 'crates/bundle-entry/Cargo.toml'
$cargoEntry = Get-Content -Raw -Encoding UTF8 $entry
if ($cargoEntry -notmatch [regex]::Escape("$crateName = { path")) {
    $rel = "../../plugins/$Me/$As"
    $cargoEntry = $cargoEntry -replace '(?m)^(\[dependencies\]\s*\r?\n)', "`$1$crateName = { path = `"$rel`" }`n"
    Set-Content -Encoding UTF8 -NoNewline $entry $cargoEntry
}
$lib = Join-Path $root 'crates/bundle-entry/src/lib.rs'
$libTxt = Get-Content -Raw -Encoding UTF8 $lib
$fnName = ($As -replace '-', '_')
if ($libTxt -notmatch [regex]::Escape("$fnName::clap_factory")) {
    $libTxt = $libTxt -replace '(?m)^(\s*)(khs_bitcrush::clap_factory,)', "`$1`$2`n`$1$fnName::clap_factory,"
    Set-Content -Encoding UTF8 -NoNewline $lib $libTxt
}

Write-Host "Forked $srcAuthor/$srcName -> $Me/$As ($clapId)."
Write-Host "Next: update the plugin struct/UI names in $dstDir, then: cargo test --workspace"
