$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $repoRoot
try {
    $buildTarget = (rustc -vV | Where-Object { $_ -like 'host: x86_64-pc-windows-*' }) -replace '^host: '
    if (-not $buildTarget) {
        throw 'A Windows x64 Rust toolchain is required'
    }
    cargo build --locked --release --bin drj --target-dir target --target $buildTarget
    if ($LASTEXITCODE -ne 0) {
        throw 'DRJ release build failed'
    }
    $packagePath = Join-Path $repoRoot 'target/dist/drj'
    New-Item -ItemType Directory -Path $packagePath -Force | Out-Null
    Copy-Item -LiteralPath 'plugin.toml', 'LICENSE', "target/$buildTarget/release/drj.exe" -Destination $packagePath -Force
    $zipPath = Join-Path $repoRoot 'target/dist/drj-windows-x64.zip'
    tar.exe -a -c -f $zipPath -C (Split-Path -Parent $packagePath) drj/plugin.toml drj/LICENSE drj/drj.exe
    if ($LASTEXITCODE -ne 0) {
        throw 'DRJ archive creation failed'
    }
    Get-Item -LiteralPath $zipPath
} finally {
    Pop-Location
}
