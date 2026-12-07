@echo off
setlocal EnableExtensions EnableDelayedExpansion

:: ============================================================================
:: build.bat — WSL Integrations: build the DLL and pack the MSI.
:: Usage:
::   build.bat            build DLL + pack (host arch)
::   build.bat --build    build DLL only, skip MSI pack
::   build.bat --cli      build the CLI test-harness EXE only
::   build.bat --pack     pack MSI only (uses existing DLL)
::   build.bat --clean    clean, then build and pack
::   build.bat --arch x86 [--build|--cli|--pack|--clean]
::                       select target arch: x86 (32-bit, unsupported)
::   build.bat --arch aarch64 [--build|--cli|--pack|--clean]
::                       select target arch: aarch64 (ARM64, experimental)
::   build.bat --help     show this help
:: ============================================================================

set "ARCH=x64"
set "TARGET=x86_64-pc-windows-msvc"
set "CONFIG=release"

:: --- detect host arch: use PROCESSOR_ARCHITEW6432 if present (we're
:: --- running under emulation), else PROCESSOR_ARCHITECTURE.
if defined PROCESSOR_ARCHITEW6432 (
    set "HOSTARCH=!PROCESSOR_ARCHITEW6432!"
) else (
    set "HOSTARCH=!PROCESSOR_ARCHITECTURE!"
)
if /i "!HOSTARCH!"=="ARM64" (
    set "ARCH=arm64"
    set "TARGET=aarch64-pc-windows-msvc"
)
if /i "!HOSTARCH!"=="x86" (
    set "ARCH=x86"
    set "TARGET=i686-pc-windows-msvc"
)

:: --- scan args: allow --arch anywhere, capture first mode flag
set "MODE="
:parse_args
if "%~1"=="" goto :args_done
if /i "%~1"=="--help" goto :usage
if /i "%~1"=="-h" goto :usage
if /i "%~1"=="/?" goto :usage
if /i "%~1"=="--arch" (
    if /i "%~2"=="aarch64" (
        set "ARCH=arm64"
        set "TARGET=aarch64-pc-windows-msvc"
    ) else if /i "%~2"=="arm64" (
        rem accepted as an alias of aarch64
        set "ARCH=arm64"
        set "TARGET=aarch64-pc-windows-msvc"
    ) else if /i "%~2"=="x64" (
        rem defaults, kept explicit for clarity
    ) else if /i "%~2"=="x86" (
        set "ARCH=x86"
        set "TARGET=i686-pc-windows-msvc"
    ) else if /i "%~2"=="x32" (
        rem accepted as an alias of x86
        set "ARCH=x86"
        set "TARGET=i686-pc-windows-msvc"
    ) else (
        echo ERROR: unknown arch '%~2' ^(expected x86, x64 or aarch64^). 1>&2
        exit /b 1
    )
    shift
) else if "%MODE%"=="" (
    set "MODE=%~1"
) else (
    echo ERROR: unexpected extra argument '%~1'. 1>&2
    echo Run build.bat --help for usage. 1>&2
    exit /b 1
)
shift
goto :parse_args
:args_done

:: --- validate captured MODE
if not "%MODE%"=="" (
    if not "%MODE%"=="--build" if not "%MODE%"=="--cli" if not "%MODE%"=="--pack" if not "%MODE%"=="--clean" (
        echo ERROR: unknown option '%MODE%'. 1>&2
        echo Run build.bat --help for usage. 1>&2
        exit /b 1
    )
)

set "DLL=target\%TARGET%\%CONFIG%\wslthumbs.dll"
set "OUTDIR=bin"
set "MSI_NAME=WslIntegrations-%ARCH%.msi"
set "MSI_OUT=%OUTDIR%\%MSI_NAME%"
set "WIXFLAGS=-acceptEula wix7"
set "FRAGMENTS=installer\Fragments\WslThumbs.wxs installer\Fragments\FileAssociations.wxs"

if "%MODE%"=="--clean" (
    echo [0/3] Cleaning ...
    cargo clean
    if exist "installer\bin" rmdir /s /q "installer\bin"
    if exist "%OUTDIR%" rmdir /s /q "%OUTDIR%"
)

if "%ARCH%"=="x86" (
    echo *************************************************************************
    echo  WARNING: x86 builds are UNSUPPORTED and EXPERIMENTAL.
    echo  64-bit Explorer cannot load a 32-bit in-proc handler; registering
    echo  this build on a 64-bit host will break the shell integration.
    echo  Intended for 32-bit hosts only. Pull requests welcome.
    echo *************************************************************************
    echo.
)
if "%ARCH%"=="arm64" (
    echo *************************************************************************
    echo  NOTE: arm64 builds are EXPERIMENTAL.
    echo  Untested on ARM64 hardware; the WiX installer fragments and
    echo  shell registration have not been validated on that platform.
    echo  Build and pack succeed, but treat the MSI as unverified.
    echo *************************************************************************
    echo.
)

:: ============================================================
:: Dependency preflight: verify tools before doing any work.
:: ============================================================
set "MISSING="
echo [pre] Verifying build dependencies ...

where cargo >nul 2>nul
if errorlevel 1 (
    echo   [MISSING] cargo — the Rust toolchain is not installed or not on PATH.
    echo            Get it from: https://rustup.rs ^(run rustup-init and restart^)
    echo            or: winget install Rustlang.Rustup
    set "MISSING=1"
)

rustup target list --installed 2>nul | findstr /C:"%TARGET%" >nul
if errorlevel 1 (
    echo   [MISSING] rust target %TARGET% is not installed.
    echo            Fix with: rustup target add %TARGET%
    echo            ^(ARM64/x86 targets also need the matching "C++ build tools"
    echo             component in Visual Studio Installer^)
    set "MISSING=1"
)

where dotnet >nul 2>nul
if errorlevel 1 (
    echo   [MISSING] dotnet — WiX v4+ is a .NET tool and needs the .NET SDK.
    echo            Get it from: https://dotnet.microsoft.com/download
    echo            or: winget install Microsoft.DotNet.SDK.8
    set "MISSING=1"
) else (
    dotnet --list-runtimes 2>nul | findstr /C:"Microsoft.NETCore.App" >nul
    if errorlevel 1 (
        echo   [MISSING] dotnet is present but has no .NET runtime installed.
        echo            Install the .NET SDK: winget install Microsoft.DotNet.SDK.8
        set "MISSING=1"
    )
)

where wix >nul 2>nul
if errorlevel 1 (
    echo   [MISSING] wix — the WiX toolset v7 CLI is not installed or not on PATH.
    echo            Fix with: dotnet tool install --global wix --version 7.*
    echo            ^(requires the .NET SDK above; then restart your shell^)
    set "MISSING=1"
)

if defined MISSING (
    echo.
    echo ERROR: build prerequisites missing. Resolve the items above and re-run. 1>&2
    exit /b 1
)
echo   [ok] cargo, target %TARGET%, dotnet, wix all present.
echo.

set "DO_BUILD=1"
set "DO_PACK=1"
set "DO_CLI=0"
if "%MODE%"=="--build" set "DO_PACK=0"
if "%MODE%"=="--pack" set "DO_BUILD=0"
if "%MODE%"=="--cli" (
    set "DO_BUILD=0"
    set "DO_PACK=0"
    set "DO_CLI=1"
)

:: --- derive display version: latest git tag, or 0.0.0-dev for untagged builds
for /f %%v in ('git describe --tags --abbrev^=0 2^>nul') do set "GITVER=%%v"
if not defined GITVER set "GITVER=v0.0.0-dev"
set "PRODUCTVERSION=%GITVER:v=%"

if "%DO_BUILD%"=="1" (
    echo [1/3] Building wslthumbs.dll ^(%CONFIG%, %TARGET%^) ...
    cargo build --lib --%CONFIG% --target %TARGET%
    if errorlevel 1 goto :fail
    if not exist "%DLL%" (
        echo ERROR: expected %DLL% but it is missing after build. 1>&2
        goto :fail
    )
    if not exist "%OUTDIR%" mkdir "%OUTDIR%"
    copy /y "%DLL%" "%OUTDIR%\wslthumbs-%ARCH%.dll" >nul
    if errorlevel 1 goto :fail
) else (
    echo [1/3] Skipping DLL build.
)

if "%DO_CLI%"=="1" (
    echo [1/3] Building wslthumbs.exe CLI test harness ^(%CONFIG%, %TARGET%^) ...
    cargo build --bin wslthumbs --features cli --%CONFIG% --target %TARGET%
    if errorlevel 1 goto :fail
    if not exist "%OUTDIR%" mkdir "%OUTDIR%"
    copy /y "target\%TARGET%\%CONFIG%\wslthumbs.exe" "%OUTDIR%\wslthumbs-cli-%ARCH%.exe" >nul
    if errorlevel 1 goto :fail
    echo.
    echo   EXE : %OUTDIR%\wslthumbs-cli-%ARCH%.exe
    echo   Usage: wslthumbs-cli-%ARCH%.exe ^<file^> [size_px]
    echo   Diagnostics go to stdout; redirect to a file to persist.
    exit /b 0
)

if "%DO_PACK%"=="1" (
    echo [2/3] Packing %MSI_NAME% ^(%ARCH%^) ...
    if not exist "%OUTDIR%" mkdir "%OUTDIR%"
    wix build %WIXFLAGS% installer\Product.wxs %FRAGMENTS% -arch %ARCH% -o "%MSI_OUT%"
    if errorlevel 1 goto :fail
) else (
    echo [2/3] Skipping pack ^(--build^).
)

echo [3/3] Done.
echo.
echo   DLL : %OUTDIR%\wslthumbs-%ARCH%.dll
if "%DO_PACK%"=="1" echo   MSI : %MSI_OUT%
exit /b 0

:usage
echo WSL Integrations build script.
echo.
echo Usage: build.bat [option] [--arch x86^|x32^|x64^|aarch64^|arm64]
echo.
echo Options:
echo   (none)      build DLL and pack MSI
echo   --build     build DLL only, skip MSI pack
echo   --cli       build the CLI test-harness EXE only
echo   --pack      pack MSI only, uses the existing DLL
echo   --clean     clean, then build and pack
echo   --help      show this help
echo.
echo Arch:
echo   x86, x64 ^(default on AMD64 hosts^), or aarch64.
echo   Detected automatically from the running OS; --arch overrides.
echo   Output artifacts are placed in the repo-root 'bin' folder.
echo.
echo   NOTE: x86 / x32 builds are UNSUPPORTED (32-bit hosts only).
echo   They build and pack, but expect rough edges. Pull requests welcome!
echo   arm64 / aarch64 builds are EXPERIMENTAL and unverified.
echo.
echo Requirements:
echo   cargo / rustup  https://rustup.rs   ^(winget install Rustlang.Rustup^)
echo   rust target     rustup target add ^<triple^> for the chosen arch
echo   .NET SDK        https://dotnet.microsoft.com ^(Microsoft.DotNet.SDK.8^)
echo   WiX v7 CLI      dotnet tool install --global wix --version 7.*
echo.
echo   The script verifies these automatically before building.
exit /b 0

:fail
echo ERROR: build failed at the step indicated above. 1>&2
exit /b 1
