param(
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) {
    $OutDir = Join-Path $Root "dist\lib"
}
$RtC = Join-Path $Root "runtime\pran_rt.c"
$RtH = Join-Path $Root "runtime\pran_rt.h"

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$TmpDir = Join-Path $env:TEMP ("pran_rt_build_" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    Write-Host "Building Windows Pran runtime libraries into $OutDir..."

    # 1. Static AOT libraries (.lib for MSVC/LLD-style lookup and .a for MinGW)
    & gcc -std=c11 -O3 -Wall -Wextra -c $RtC -o (Join-Path $TmpDir "rt_gc.o")
    if ($LASTEXITCODE -ne 0) { throw "Failed to compile rt_gc.o" }
    & ar rcs (Join-Path $OutDir "libpran_rt_gc.a") (Join-Path $TmpDir "rt_gc.o")
    if ($LASTEXITCODE -ne 0) { throw "Failed to archive libpran_rt_gc.a" }
    Copy-Item -Force (Join-Path $OutDir "libpran_rt_gc.a") (Join-Path $OutDir "pran_rt_gc.lib")

    & gcc -std=c11 -O3 -Wall -Wextra -DPRAN_NO_GC -c $RtC -o (Join-Path $TmpDir "rt_nogc.o")
    if ($LASTEXITCODE -ne 0) { throw "Failed to compile rt_nogc.o" }
    & ar rcs (Join-Path $OutDir "libpran_rt_nogc.a") (Join-Path $TmpDir "rt_nogc.o")
    if ($LASTEXITCODE -ne 0) { throw "Failed to archive libpran_rt_nogc.a" }
    Copy-Item -Force (Join-Path $OutDir "libpran_rt_nogc.a") (Join-Path $OutDir "pran_rt_nogc.lib")

    # 2. Shared JIT DLLs (statically link winpthread/libgcc so end users need zero MinGW DLLs!)
    # Note: link order matters — static flags MUST come AFTER $RtC!
    & gcc -std=c11 -O3 -shared -Wall -Wextra -DPRAN_BUILD_SHARED -static-libgcc `
        $RtC -o (Join-Path $OutDir "pran_rt_gc.dll") `
        "-Wl,-Bstatic" -lpthread "-Wl,-Bdynamic" -lm -lws2_32
    if ($LASTEXITCODE -ne 0) { throw "Failed to build pran_rt_gc.dll" }

    & gcc -std=c11 -O3 -shared -Wall -Wextra -DPRAN_NO_GC -DPRAN_JIT_RT -DPRAN_BUILD_SHARED -static-libgcc `
        $RtC -o (Join-Path $OutDir "pran_rt_nogc.dll") `
        "-Wl,-Bstatic" -lpthread "-Wl,-Bdynamic" -lm -lws2_32
    if ($LASTEXITCODE -ne 0) { throw "Failed to build pran_rt_nogc.dll" }

    Copy-Item -Force $RtH (Join-Path $OutDir "pran_rt.h")

    Get-ChildItem $OutDir | Select-Object Name, Length | Format-Table -AutoSize
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
