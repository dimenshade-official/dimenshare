# Builds dist\Dimenshare-Setup.exe.
#
# Needs Rust and NSIS 3 (winget install NSIS.NSIS).

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$dist = Join-Path $root 'dist'
$target = 'x86_64-pc-windows-msvc'
$cargo = (Get-Command cargo -ErrorAction SilentlyContinue).Source
if (-not $cargo) { $cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe" }
$makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
if (-not (Test-Path $makensis)) { throw 'NSIS is missing: winget install NSIS.NSIS' }

Push-Location $root
try {
    [Console]::OutputEncoding = [Text.Encoding]::UTF8
    New-Item -ItemType Directory -Force $dist | Out-Null

    # Includes Microsoft's C runtime in the program. Otherwise it would not start on a PC
    # that has never had the Visual C++ Redistributable installed.
    $flags = @('-Ctarget-feature=+crt-static')
    # A folder of its own: these flags would make the usual one rebuild everything.
    $build = Join-Path ([IO.Path]::GetTempPath()) 'dimenshare-installer'
    # Messages about crashes name source files. Without this, they would do so with the
    # full path, and so with the name of whoever built the program.
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
    $flags += "--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=dimenshare", "--remap-path-prefix=$build=build"
    $flags += '-Clink-arg=/PDBALTPATH:%_PDB%'
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1F
    & $cargo build --release --locked --package dimenshare --target $target --target-dir $build
    if ($LASTEXITCODE) { throw 'the build failed' }

    # The licences of all libraries in the program require passing them on with it.
    $registry = Get-ChildItem "$cargoHome\registry\src" -Directory
    $crates = & $cargo tree --package dimenshare --edges normal --prefix none --target $target --format '{p}|{l}' |
        Where-Object { $_ -match '^(\S+) v([^ |]+)[^|]*\|(.*)$' -and $_ -notmatch '^dimenshare' } |
        ForEach-Object { [pscustomobject]@{ Name = $Matches[1]; Version = $Matches[2]; Licence = $Matches[3] -replace ' \(\*\)$' } } |
        Sort-Object Name, Version -Unique
    $texts = [ordered]@{}
    foreach ($crate in $crates) {
        $folder = $registry | ForEach-Object { Join-Path $_.FullName "$($crate.Name)-$($crate.Version)" } | Where-Object { Test-Path $_ }
        $files = Get-ChildItem $folder -File | Where-Object Name -Match '^(licen[cs]e|copying|notice|copyright)'
        if (-not $files) { Write-Warning "$($crate.Name) comes without a licence file ($($crate.Licence))" }
        foreach ($file in $files) {
            # Many share the same text, so print each text once.
            $text = [IO.File]::ReadAllText($file.FullName).Replace("`r`n", "`n").Trim()
            if (-not $texts.Contains($text)) { $texts[$text] = @() }
            $texts[$text] += "$($crate.Name) $($crate.Version)"
        }
    }
    $playfair = [IO.File]::ReadAllText("$root\crates\crypto\vendor\playfair\LICENSE.md").Trim()
    $notices = @("Dimenshare contains the following software.", '') +
        'playfair (GPL-3.0)' +
        ($crates | ForEach-Object { "$($_.Name) $($_.Version) ($($_.Licence))" }) +
        '' + ('=' * 80) + 'playfair' + ('=' * 80) + '' + $playfair + ''
    foreach ($entry in $texts.GetEnumerator()) {
        $notices += ('=' * 80), ($entry.Value -join ', '), ('=' * 80), '', $entry.Key, ''
    }
    $noticesFile = Join-Path $build 'THIRD-PARTY.txt'
    [IO.File]::WriteAllText($noticesFile, ($notices -join "`n").Replace("`n", "`r`n"), (New-Object Text.UTF8Encoding($true)))

    $program = Join-Path $build "$target\release\dimenshare.exe"
    $bytes = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($program))
    if ($bytes.Contains("\Users\$env:USERNAME")) { throw 'the program contains paths of this PC' }
    $version = (Get-Item $program).VersionInfo.FileVersion
    $output = Join-Path $dist 'Dimenshare-Setup.exe'
    & $makensis /V2 /WX /INPUTCHARSET UTF8 "/DVERSION=$version" "/DPROGRAM=$program" "/DNOTICES=$noticesFile" "/DOUTPUT=$output" "$PSScriptRoot\dimenshare.nsi"
    if ($LASTEXITCODE) { throw 'makensis failed' }

    $size = [math]::Round((Get-Item $output).Length / 1MB, 1)
    "Dimenshare $version, $($crates.Count) libraries, $size MB: $output"
    "SHA-256: $((Get-FileHash $output).Hash.ToLower())"
} finally {
    Pop-Location
}