# Writes crates\app\assets\THIRD-PARTY.txt: the licences of everything that is inside the program.
# Run it after each change of Cargo.lock. -Out names another file, for a look at it.
# Needs `cargo install cargo-about --locked`. Windows PowerShell 5.1.
param([string]$Out)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root 'crates\app\assets'
if (-not $Out) { $Out = Join-Path $assets 'THIRD-PARTY.txt' }
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:Path = (Join-Path $cargoHome 'bin') + ';' + $env:Path
$utf8 = New-Object Text.UTF8Encoding($false)
$line = '-' * 80

function Read-Text($path) { [IO.File]::ReadAllText($path, $utf8).Trim("`r", "`n") }

$part = [IO.Path]::GetTempFileName()
Push-Location $root
try {
    # Fails when a crate has a licence that about.toml does not list.
    cargo about generate --locked --fail -m crates/app/Cargo.toml -o $part about.hbs
    if ($LASTEXITCODE -ne 0) { throw 'cargo about failed.' }
    $crates = Read-Text $part
    # A crate without a licence file gets the general text, which has blanks.
    $crates = $crates -replace '(?m)^Copyright \(c\) <year> <[^>\r\n]+>\.?', 'Copyright (c) the authors of the packages named above'
}
finally {
    Pop-Location
    Remove-Item $part -ErrorAction SilentlyContinue
}

$parts = @(
    'Blinkcap contains the work of others. It is named below, with its licences.',
    '',
    $line,
    'Commissioner, the typeface - SIL Open Font License 1.1',
    '',
    (Read-Text (Join-Path $assets 'fonts\LICENSE-COMMISSIONER.txt')),
    '',
    $line,
    'Phosphor Icons - https://github.com/phosphor-icons/core',
    '',
    (Read-Text (Join-Path $assets 'icons\LICENSE-PHOSPHOR.txt')),
    '',
    $line,
    'The Rust standard library - https://github.com/rust-lang/rust',
    'Copyright (c) The Rust Project Contributors. MIT OR Apache-2.0; the texts of both',
    'licences are in this file.',
    '',
    $crates
)
# One kind of line end, and no spaces at the ends of lines.
$text = ($parts -join "`n") -replace "`r`n?", "`n" -replace '[ \t]+(?=\n)', ''
# Some copyright lines give the e-mail addresses of the authors. The licences ask for the names
# only, so the addresses are left out here.
$address = '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}'
$text = $text -replace "[ \t]*[<(\[]\s*(mailto:)?$address\s*[>)\]]", '' -replace $address, '(address left out)'
[IO.File]::WriteAllText($Out, $text.TrimEnd() + "`n", $utf8)
'{0}: {1:N0} KB' -f $Out, ((Get-Item -LiteralPath $Out).Length / 1KB)
