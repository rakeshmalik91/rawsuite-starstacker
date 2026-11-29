@echo off
setlocal

for %%I in ("%~dp0..") do set "RAWSUITE_ROOT=%%~fI"
set "RAWSUITE_PICK_DIR=%RAWSUITE_ROOT%\rawsuite-pick"
set "RAWSUITE_DEVELOP_DIR=%RAWSUITE_ROOT%\rawsuite-develop"
set "RAWSUITE_STARSTACKER_DIR=%RAWSUITE_ROOT%\rawsuite-starstacker"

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

if not exist "%RAWSUITE_PICK_DIR%\Cargo.toml" (
    echo [ERROR] RawSuite: Pick repo not found at "%RAWSUITE_PICK_DIR%".
    exit /b 1
)
if not exist "%RAWSUITE_DEVELOP_DIR%\Cargo.toml" (
    echo [ERROR] RawSuite: Develop repo not found at "%RAWSUITE_DEVELOP_DIR%".
    exit /b 1
)
if not exist "%RAWSUITE_STARSTACKER_DIR%\Cargo.toml" (
    echo [ERROR] RawSuite - StarStacker repo not found at "%RAWSUITE_STARSTACKER_DIR%".
    exit /b 1
)

call :build_app "%RAWSUITE_PICK_DIR%\Cargo.toml" "rawsuite-pick-app" "RawSuite: Pick"
if errorlevel 1 exit /b 1

call :build_app "%RAWSUITE_DEVELOP_DIR%\Cargo.toml" "rawsuite-develop-app" "RawSuite: Develop"
if errorlevel 1 exit /b 1

call :build_app "%RAWSUITE_STARSTACKER_DIR%\Cargo.toml" "" "RawSuite - StarStacker"
if errorlevel 1 exit /b 1

echo.
echo ============================================
echo  All three release builds succeeded!
echo  - "%RAWSUITE_PICK_DIR%\target\release\rawsuite-pick.exe"
echo  - "%RAWSUITE_DEVELOP_DIR%\target\release\rawsuite-develop.exe"
echo  - "%RAWSUITE_STARSTACKER_DIR%\target\release\rawsuite-starstacker.exe"
echo  - "%RAWSUITE_STARSTACKER_DIR%\target\release\rawsuite-starstacker-cli.exe"
echo ============================================
exit /b 0

:build_app
echo.
echo ============================================
echo  Building %~3 (release)
echo ============================================
if "%~2"=="" (
    "%CARGO_BIN%" build --release --manifest-path "%~1"
) else (
    "%CARGO_BIN%" build --release --manifest-path "%~1" -p %~2
)
if errorlevel 1 (
    echo [ERROR] %~3 build failed.
    exit /b 1
)
exit /b 0
