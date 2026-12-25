# Install jsglean on Windows: download the release for this machine, check it
# against the release's checksums, and put it in the user's PATH.
#
#   $env:JSGLEAN_VERSION      a version such as 0.1.0 (default: the latest)
#   $env:JSGLEAN_INSTALL_DIR  where to (default: %LOCALAPPDATA%\Programs\jsglean)
#   $env:JSGLEAN_DOWNLOAD     another place that holds the release's files

# in a block of its own: run through iex, it changes nothing in the session
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # it slows Windows PowerShell's downloads
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'https://github.com/awdr74100/jsglean'
    $dir = if ($env:JSGLEAN_INSTALL_DIR) { $env:JSGLEAN_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\jsglean' }
    # the machine's own, also from a 32-bit or emulated shell
    $machine = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment').PROCESSOR_ARCHITECTURE
    $arch = switch ($machine) {
        'AMD64' { 'x86_64' }
        'ARM64' { 'aarch64' }
        default { throw "install: no binary for $machine; see $repo#install" }
    }

    $from = if ($env:JSGLEAN_DOWNLOAD) { $env:JSGLEAN_DOWNLOAD }
    elseif ($env:JSGLEAN_VERSION) { "$repo/releases/download/v$($env:JSGLEAN_VERSION -replace '^v')" }
    else { "$repo/releases/latest/download" }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        $sums = Join-Path $tmp 'checksums.txt'
        Invoke-WebRequest "$from/checksums.txt" -OutFile $sums -UseBasicParsing
        $line = Get-Content $sums | Where-Object { $_ -match "^[0-9a-f]{64} [ *]jsglean-[0-9A-Za-z.+-]+-$arch-pc-windows-msvc\.zip$" } | Select-Object -First 1
        if (-not $line) { throw "install: the release has no binary for $arch Windows" }
        $want = $line.Substring(0, 64)
        $file = $line.Substring(66)
        $zip = Join-Path $tmp $file
        Invoke-WebRequest "$from/$file" -OutFile $zip -UseBasicParsing
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $want) {
            throw "install: $file does not match its checksum; nothing was installed"
        }
        Expand-Archive $zip (Join-Path $tmp 'out')
        New-Item -ItemType Directory $dir -Force | Out-Null
        Copy-Item (Join-Path $tmp 'out\jsglean.exe') $dir -Force
    }
    finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    $exe = Join-Path $dir 'jsglean.exe'
    Write-Output "Installed $(& $exe -version) to $exe"
    $path = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($path -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', (@($path, $dir) | Where-Object { $_ }) -join ';', 'User')
        Write-Output 'Added it to your PATH: open a new terminal to use it.'
    }
}
