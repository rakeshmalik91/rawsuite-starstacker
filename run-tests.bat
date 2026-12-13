@echo off
setlocal enabledelayedexpansion

echo === RawSuite - StarStacker - Clippy ===
cargo clippy --all-targets -- -D warnings
if errorlevel 1 exit /b %errorlevel%

echo.
echo === RawSuite - StarStacker - Workspace Unit and Integration Tests ===
cargo test --workspace
if errorlevel 1 exit /b %errorlevel%

echo.
echo All checks passed!
