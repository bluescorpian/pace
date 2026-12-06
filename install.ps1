# Installs pace from its GitHub release on Windows: the steps of README.md,
# Install, with the download. It needs no administrator rights.
#
#   irm https://raw.githubusercontent.com/bluescorpian/pace/main/install.ps1 | iex
#
# Environment, as for install.sh:
#   PACE_VERSION      the release to install, as 0.1.0 or v0.1.0; default
#                     the latest. Once installed, pace must report it.
#   PACE_INSTALL_DIR  where pace.exe goes; default
#                     %LOCALAPPDATA%\Programs\pace, which is added to the
#                     user Path if it is not there.
#   PACE_BASE_URL     the directory holding the archives (file:// works);
#                     default the release's download URL.
#
# Downloads use curl.exe, part of Windows since Windows 10 1803, which also
# reads file:// URLs. Everything is in one script block, run on the last
# line, so a download cut short runs nothing.
& {
    $ErrorActionPreference = 'Stop'
    $repo = 'https://github.com/bluescorpian/pace'
    $archive = 'pace-x86_64-pc-windows-msvc.zip'
    $version = "$env:PACE_VERSION".TrimStart('v')
    if ($env:PACE_BASE_URL) { $base = $env:PACE_BASE_URL.TrimEnd('/') }
    elseif ($version) { $base = "$repo/releases/download/v$version" }
    else { $base = "$repo/releases/latest/download" }
    $dir = if ($env:PACE_INSTALL_DIR) { $env:PACE_INSTALL_DIR } else { "$env:LOCALAPPDATA\Programs\pace" }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        Write-Host "pace-install: downloading $base/$archive"
        foreach ($name in $archive, "$archive.sha256") {
            curl.exe -fsSL -o (Join-Path $tmp $name) "$base/$name"
            if ($LASTEXITCODE -ne 0) {
                throw "download of $name failed; while the repository is private, use the gh release download route (README.md, Install)"
            }
        }
        $zip = Join-Path $tmp $archive
        $want = (Get-Content "$zip.sha256").Split(' ')[0]
        $got = (Get-FileHash $zip -Algorithm SHA256).Hash
        if ($got -ne $want) { throw "checksum mismatch for ${archive}: got $got, want $want" }
        Expand-Archive $zip -DestinationPath $dir -Force
    } finally {
        Remove-Item -Recurse -Force $tmp
    }

    $exe = Join-Path $dir 'pace.exe'
    $installed = & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "$exe does not run" }
    if ($version -and $installed -ne "pace $version") { throw "$exe reports '$installed', not pace $version" }
    Write-Host "pace-install: installed $installed at $exe"

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($userPath -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', (@($userPath, $dir) -ne '' -ne $null) -join ';', 'User')
        Write-Host "pace-install: added $dir to your user Path; open a new terminal to use it"
    }
    Write-Host "pace-install: next: run 'pace setup' to wire your coding agents to it"
}
