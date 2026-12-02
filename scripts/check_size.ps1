param(
    [int]$WarnLimitBytes = 358400,   # 350 KB target
    [int]$HardLimitBytes = 524288    # 512 KB hard limit
)

$ErrorActionPreference = "Stop"
Push-Location (Join-Path $PSScriptRoot "..\crates\slimkvm-core")
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
    $exe = Get-Item (Join-Path $targetDir "release\slimkvm.exe")
    $size = $exe.Length
    $kb = [Math]::Round($size / 1024.0, 2)
    Write-Host "========================================="
    Write-Host "SlimKVM.exe size: $size bytes ($kb KB)"
    Write-Host "Target: <= $([Math]::Round($WarnLimitBytes / 1024.0, 0)) KB | Hard limit: <= $([Math]::Round($HardLimitBytes / 1024.0, 0)) KB"
    Write-Host "========================================="

    # Check DLL imports using dumpbin if available (search standard VS & custom tool paths)
    $dumpbin = @(
        "C:\Program Files*\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe",
        "D:\*\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe",
        "D:\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe"
    ) | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue } | Select-Object -First 1
    if ($dumpbin) {
        $imports = & $dumpbin.FullName /imports $exe.FullName
        $dlls = $imports | Select-String -Pattern "^\s+([A-Za-z0-9_\-\.]+\.dll)\s*$" | ForEach-Object { $_.Matches[0].Groups[1].Value }
        Write-Host "Imported DLLs:"
        foreach ($d in $dlls) { Write-Host "  - $d" }

        $forbidden = $dlls | Where-Object { $_ -match "(vcruntime|msvcp|ucrtbase|api-ms-win-crt)" }
        if ($forbidden) {
            Write-Error "FORBIDDEN CRT DLL dependency detected: $($forbidden -join ', ')"
            exit 2
        }
    }

    if ($size -gt $HardLimitBytes) {
        Write-Error "FAIL: exe size $size bytes exceeds hard limit $HardLimitBytes bytes ($([Math]::Round($HardLimitBytes / 1024.0, 0)) KB)!"
        exit 1
    }
    if ($size -gt $WarnLimitBytes) {
        Write-Warning "WARN: exe size $size bytes exceeds target $WarnLimitBytes bytes ($([Math]::Round($WarnLimitBytes / 1024.0, 0)) KB)."
    } else {
        Write-Host "PASS: exe size is within $([Math]::Round($WarnLimitBytes / 1024.0, 0)) KB target!" -ForegroundColor Green
    }
} finally {
    Pop-Location
}
