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
        Expand-Archive $zip -DestinationPath $tmp
        # pace.exe alone goes into $dir. A running pace.exe cannot be
        # replaced but can be renamed, so the old one is moved aside first.
        New-Item -ItemType Directory -Force $dir | Out-Null
        $exe = Join-Path $dir 'pace.exe'
        try {
            Move-Item -Force (Join-Path $tmp 'pace.exe') $exe
        } catch {
            Move-Item -Force $exe "$exe.old"
            Move-Item (Join-Path $tmp 'pace.exe') $exe
            Write-Host "pace-install: a running pace holds the old binary; delete $exe.old once it exits"
        }
    } finally {
        Remove-Item -Recurse -Force $tmp
    }

    $installed = & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "$exe does not run" }
    if ($version -and $installed -ne "pace $version") { throw "$exe reports '$installed', not pace $version" }
    Write-Host "pace-install: installed $installed at $exe"

    # The user Path is read and written unexpanded, as REG_EXPAND_SZ:
    # [Environment]::SetEnvironmentVariable would store it expanded, as
    # REG_SZ, freezing entries such as %USERPROFILE%\bin. Clearing an unset
    # variable through it then tells running programs (Explorer, so new
    # terminals) that the environment changed.
    $key = Get-Item 'HKCU:\Environment'
    $entries = @($key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') -split ';' -ne '')
    if ($entries -notcontains $dir) {
        Set-ItemProperty $key.PSPath Path (($entries + $dir) -join ';') -Type ExpandString
        [Environment]::SetEnvironmentVariable('PACE_INSTALL_UNUSED', $null, 'User')
        Write-Host "pace-install: added $dir to your user Path; open a new terminal to use it"
    }
    Write-Host "pace-install: next: run 'pace setup' to wire your coding agents to it"
}
