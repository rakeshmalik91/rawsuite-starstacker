@echo off
setlocal

set "REPO_DIR=%~dp0"
if "%REPO_DIR:~-1%"=="\" set "REPO_DIR=%REPO_DIR:~0,-1%"

where cargo >nul 2>&1
if errorlevel 1 (
    if exist "%USERPROFILE%\.cargo\bin\cargo.exe" (
        set "CARGO_BIN=%USERPROFILE%\.cargo\bin\cargo.exe"
    ) else (
        echo [ERROR] cargo not found in PATH or "%USERPROFILE%\.cargo\bin\cargo.exe".
        exit /b 1
    )
) else (
    set "CARGO_BIN=cargo"
)

set "SKIP_BUILD=0"
set "NO_PUBLISH=0"
set "REMOVE_OLDER=0"
set "NO_MSI=0"
set "REL_VER="
if not defined PKG_RELEASE_NOTICE set "PKG_RELEASE_NOTICE="
:parse_args
if "%~1"=="" goto args_done
if /I "%~1"=="--skip-build" (
    set "SKIP_BUILD=1"
) else if /I "%~1"=="--no-publish" (
    set "NO_PUBLISH=1"
) else if /I "%~1"=="--remove-older-releases" (
    set "REMOVE_OLDER=1"
) else if /I "%~1"=="--no-msi" (
    set "NO_MSI=1"
) else if /I "%~1"=="--notice" (
    shift
    set "PKG_RELEASE_NOTICE=%~1"
) else if not defined REL_VER (
    set "REL_VER=%~1"
)
shift
goto parse_args
:args_done

if "%SKIP_BUILD%"=="0" (
    set "BUILD_REL_VER=%REL_VER%"
    if not defined BUILD_REL_VER (
        for /f %%i in ('powershell -NoProfile -Command "Get-Date -Format yyyy.MM.dd"') do set "BUILD_REL_VER=%%i"
    )
    set "RAWSUITE_VERSION=%BUILD_REL_VER%"
    echo ============================================
    echo  Building RawSuite - StarStacker ^(release %BUILD_REL_VER%^)
    echo ============================================
    "%CARGO_BIN%" build --release --manifest-path "%REPO_DIR%\Cargo.toml"
    if errorlevel 1 (
        echo [ERROR] Release build failed.
        exit /b 1
    )
)

set "PKG_REPO=%REPO_DIR%"
set "PKG_VER=%REL_VER%"
set "PKG_NO_PUBLISH=%NO_PUBLISH%"
set "PKG_NO_MSI=%NO_MSI%"
set "PKG_REMOVE_OLDER=%REMOVE_OLDER%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%REPO_DIR%\installer\package-release.ps1"

if errorlevel 1 (
    echo [ERROR] Packaging failed.
    exit /b 1
)
exit /b 0
