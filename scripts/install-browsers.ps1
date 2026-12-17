$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Net.Http

$BinDir = Join-Path $HOME '.drj\bin'
$CacheDir = Join-Path $BinDir '.cache'
New-Item -ItemType Directory -Path $BinDir -Force | Out-Null
New-Item -ItemType Directory -Path $CacheDir -Force | Out-Null

Write-Host "DRJ local browser bin dir: $BinDir"
Write-Host "Fallback ladder: obscura -> chromium -> built-in http_browser -> Chrome Relay"

function Get-HttpClient {
    param([int]$TimeoutSec = 30)
    $handler = New-Object System.Net.Http.HttpClientHandler
    $handler.AllowAutoRedirect = $true
    $client = New-Object System.Net.Http.HttpClient($handler)
    $client.Timeout = [TimeSpan]::FromSeconds($TimeoutSec)
    $client.DefaultRequestHeaders.UserAgent.ParseAdd("drj-installer/1.0")
    return $client
}

function Invoke-ResumableChunkedDownload {
    param(
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$OutFile,
        [int]$Concurrency = 4
    )

    $client = Get-HttpClient -TimeoutSec 60
    try {
        $headReq = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Head, $Url)
        $headResp = $client.SendAsync($headReq).GetAwaiter().GetResult()
        if (-not $headResp.IsSuccessStatusCode) {
            throw "HEAD failed: $($headResp.StatusCode)"
        }

        $totalBytes = $headResp.Content.Headers.ContentLength
        $acceptRanges = ($headResp.Headers.AcceptRanges -contains 'bytes')

        if ($acceptRanges -and $totalBytes -and $totalBytes -gt 4MB) {
            Write-Host "  Range concurrent resume ($([Math]::Round($totalBytes / 1MB, 2)) MB, $Concurrency threads)..."
            $chunkSize = [int64][Math]::Ceiling($totalBytes / $Concurrency)
            $jobs = @()

            for ($i = 0; $i -lt $Concurrency; $i++) {
                $start = [int64]$i * $chunkSize
                if ($start -ge $totalBytes) { break }
                $end = [int64][Math]::Min($totalBytes - 1, ($i + 1) * $chunkSize - 1)
                $partFile = "$OutFile.part.$i"

                $jobs += Start-Job -ScriptBlock {
                    param($chunkUrl, $destPart, $rangeStart, $rangeEnd)
                    Add-Type -AssemblyName System.Net.Http
                    $existing = if (Test-Path $destPart) { (Get-Item $destPart).Length } else { 0L }
                    $targetLen = $rangeEnd - $rangeStart + 1
                    if ($existing -ge $targetLen) { return }

                    $reqStart = $rangeStart + $existing
                    $handler = New-Object System.Net.Http.HttpClientHandler
                    $handler.AllowAutoRedirect = $true
                    $c = New-Object System.Net.Http.HttpClient($handler)
                    $c.Timeout = [TimeSpan]::FromMinutes(10)
                    $c.DefaultRequestHeaders.UserAgent.ParseAdd("drj-installer/1.0")
                    try {
                        $req = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Get, $chunkUrl)
                        $req.Headers.Range = New-Object System.Net.Http.Headers.RangeHeaderValue($reqStart, $rangeEnd)
                        $resp = $c.SendAsync($req, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
                        if (-not $resp.IsSuccessStatusCode) {
                            throw "Chunk HTTP $($resp.StatusCode)"
                        }
                        $inStream = $resp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
                        $mode = if ($existing -gt 0 -and $resp.StatusCode -eq [System.Net.HttpStatusCode]::PartialContent) {
                            [System.IO.FileMode]::Append
                        } else {
                            [System.IO.FileMode]::Create
                        }
                        $outStream = [System.IO.File]::Open($destPart, $mode, [System.IO.FileAccess]::Write)
                        try {
                            $inStream.CopyTo($outStream)
                        } finally {
                            $outStream.Dispose()
                            $inStream.Dispose()
                        }
                    } finally {
                        $c.Dispose()
                    }
                } -ArgumentList $Url, $partFile, $start, $end
            }

            Wait-Job -Job $jobs | Out-Null
            $failed = $jobs | Where-Object { $_.State -ne 'Completed' }
            foreach ($j in $jobs) {
                Receive-Job -Job $j -ErrorAction Stop | Out-Null
                Remove-Job -Job $j -Force
            }
            if ($failed) { throw "One or more download chunks failed" }

            $tmpOut = "$OutFile.merging"
            $outStream = [System.IO.File]::Create($tmpOut)
            try {
                for ($i = 0; $i -lt $Concurrency; $i++) {
                    $partFile = "$OutFile.part.$i"
                    if (-not (Test-Path $partFile)) { break }
                    $inStream = [System.IO.File]::OpenRead($partFile)
                    try { $inStream.CopyTo($outStream) } finally { $inStream.Dispose() }
                }
            } finally {
                $outStream.Dispose()
            }
            Move-Item -Path $tmpOut -Destination $OutFile -Force
            Get-ChildItem -Path "$OutFile.part.*" -ErrorAction SilentlyContinue | Remove-Item -Force
        } else {
            Write-Host "  Single-stream resumable download..."
            $partFile = "$OutFile.part"
            $existing = if (Test-Path $partFile) { (Get-Item $partFile).Length } else { 0L }
            $req = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Get, $Url)
            if ($existing -gt 0) {
                $req.Headers.Range = New-Object System.Net.Http.Headers.RangeHeaderValue($existing, $null)
            }
            $resp = $client.SendAsync($req, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
            if (-not $resp.IsSuccessStatusCode) {
                throw "HTTP $($resp.StatusCode)"
            }
            $inStream = $resp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
            $mode = if ($existing -gt 0 -and $resp.StatusCode -eq [System.Net.HttpStatusCode]::PartialContent) {
                [System.IO.FileMode]::Append
            } else {
                [System.IO.FileMode]::Create
            }
            $outStream = [System.IO.File]::Open($partFile, $mode, [System.IO.FileAccess]::Write)
            try { $inStream.CopyTo($outStream) } finally {
                $outStream.Dispose()
                $inStream.Dispose()
            }
            Move-Item -Path $partFile -Destination $OutFile -Force
        }
    } finally {
        $client.Dispose()
    }
}

function Expand-WithMirrorFallback {
    param(
        [Parameter(Mandatory)][string[]]$Urls,
        [Parameter(Mandatory)][string]$ArchivePath,
        [Parameter(Mandatory)][string]$ExtractTo
    )
    foreach ($u in $Urls) {
        if ([string]::IsNullOrWhiteSpace($u)) { continue }
        Write-Host "  Trying: $u"
        try {
            Invoke-ResumableChunkedDownload -Url $u -OutFile $ArchivePath -Concurrency 4
            Expand-Archive -Path $ArchivePath -DestinationPath $ExtractTo -Force
            Remove-Item $ArchivePath -Force -ErrorAction SilentlyContinue
            return $true
        } catch {
            Write-Host "  Mirror failed ($($_.Exception.Message)), trying next fallback..."
        }
    }
    return $false
}

function Get-GitHubCandidates {
    param([string]$DirectUrl)
    $list = @($DirectUrl)
    $list += "https://gh-proxy.com/$DirectUrl"
    $list += "https://ghfast.top/$DirectUrl"
    return $list
}

# 1. Obscura (GitHub -> gh-proxy -> Gitee)
$obscuraFound = (Test-Path (Join-Path $BinDir 'obscura.exe')) -or (Test-Path (Join-Path $BinDir 'obscura\obscura.exe'))
if (-not $obscuraFound) {
    Write-Host "`n[1/2] Fetching Obscura (h4ckf0r0day/obscura)..."
    $obscuraUrls = @()
    if ($env:DRJ_OBSCURA_MIRROR) { $obscuraUrls += $env:DRJ_OBSCURA_MIRROR }
    try {
        $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/h4ckf0r0day/obscura/releases/latest" -Headers @{ "User-Agent" = "drj-installer" } -TimeoutSec 10
        $asset = $rel.assets | Where-Object { $_.name -match 'windows.*x86_64|win.*x64|windows.*\.zip' } | Select-Object -First 1
        if ($asset) {
            $obscuraUrls += Get-GitHubCandidates -DirectUrl $asset.browser_download_url
        }
    } catch {
        Write-Host "  GitHub API check skipped: $($_.Exception.Message)"
    }
    $obscuraUrls += "https://gitee.com/mirrors/obscura/releases/latest/download/obscura-windows-x86_64.zip"
    $ok = Expand-WithMirrorFallback -Urls $obscuraUrls -ArchivePath (Join-Path $CacheDir 'obscura.zip') -ExtractTo (Join-Path $BinDir 'obscura')
    if ($ok) { Write-Host "Installed Obscura to $BinDir\obscura" }
    else { Write-Host "Obscura prebuilt archive unavailable (build from source into $BinDir or set DRJ_OBSCURA_BIN)." }
} else {
    Write-Host "`n[1/2] Obscura already present, skipping."
}

# 2. Chromium (Chrome for Testing -> npmmirror -> Gitee)
$existingChrome = @(
    (Join-Path $BinDir 'chromium\chrome.exe'),
    (Join-Path $BinDir 'chrome-win64\chrome.exe'),
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe",
    "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1

if (-not $existingChrome) {
    Write-Host "`n[2/2] Fetching Chromium (Chrome for Testing / npmmirror fallback)..."
    $chromeUrls = @()
    if ($env:DRJ_CHROMIUM_MIRROR) { $chromeUrls += $env:DRJ_CHROMIUM_MIRROR }
    $cftVersion = $null
    foreach ($metaUrl in @(
        "https://registry.npmmirror.com/-/binary/chrome-for-testing/LATEST_RELEASE_STABLE",
        "https://googlechromelabs.github.io/chrome-for-testing/LATEST_RELEASE_STABLE"
    )) {
        try {
            $v = (Invoke-RestMethod -Uri $metaUrl -TimeoutSec 10).Trim()
            if ($v -match '^\d+\.\d+\.\d+\.\d+$') { $cftVersion = $v; break }
        } catch {}
    }
    if ($cftVersion) {
        $chromeUrls += "https://registry.npmmirror.com/-/binary/chrome-for-testing/$cftVersion/win64/chrome-win64.zip"
        $chromeUrls += "https://storage.googleapis.com/chrome-for-testing-public/$cftVersion/win64/chrome-win64.zip"
    }
    $chromeUrls += "https://gitee.com/mirrors/chromium-bin/releases/latest/download/chrome-win64.zip"

    $ok = Expand-WithMirrorFallback -Urls $chromeUrls -ArchivePath (Join-Path $CacheDir 'chrome-win64.zip') -ExtractTo $BinDir
    if ($ok) { Write-Host "Installed Chromium to $BinDir\chrome-win64" }
    else { Write-Host "Chromium download failed; check network or set DRJ_CHROMIUM_BIN." }
} else {
    Write-Host "`n[2/2] Detected local Chromium/Edge: $existingChrome"
}

Write-Host "`nDone. Override paths via DRJ_OBSCURA_BIN / DRJ_CHROMIUM_BIN."
