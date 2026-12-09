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
set "REL_VER="
:parse_args
if "%~1"=="" goto args_done
if /I "%~1"=="--skip-build" (
    set "SKIP_BUILD=1"
) else if /I "%~1"=="--no-publish" (
    set "NO_PUBLISH=1"
) else if not defined REL_VER (
    set "REL_VER=%~1"
)
shift
goto parse_args
:args_done

if "%SKIP_BUILD%"=="0" (
    echo ============================================
    echo  Building RawSuite - StarStacker ^(release^)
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
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
    "$ErrorActionPreference = 'Stop';" ^
    "$repo = $env:PKG_REPO;" ^
    "$ver = $env:PKG_VER;" ^
    "if ([string]::IsNullOrWhiteSpace($ver)) {" ^
    "  $ver = Get-Date -Format 'yyyy.MM.dd';" ^
    "}" ^
    "$ver = $ver.TrimStart('v');" ^
    "$dist = Join-Path $repo 'target\release\dist';" ^
    "$stage = Join-Path $dist 'stage_starstacker';" ^
    "$zipName = 'rawsuite-starstacker-v' + $ver + '-win64.zip';" ^
    "$zipPath = Join-Path $dist $zipName;" ^
    "$checksumPath = Join-Path $dist 'checksums.txt';" ^
    "if (Test-Path $stage) { Remove-Item $stage -Recurse -Force };" ^
    "if (Test-Path $zipPath) { Remove-Item $zipPath -Force };" ^
    "New-Item -ItemType Directory -Force -Path $stage | Out-Null;" ^
    "$exe = Join-Path $repo 'target\release\rawsuite-starstacker.exe';" ^
    "$cli = Join-Path $repo 'target\release\rawsuite-starstacker-cli.exe';" ^
    "if (-not (Test-Path $exe)) { throw ('Missing release binary: ' + $exe) };" ^
    "if (-not (Test-Path $cli)) { throw ('Missing CLI binary: ' + $cli) };" ^
    "Copy-Item $exe $stage;" ^
    "Copy-Item $cli $stage;" ^
    "Copy-Item (Join-Path $repo 'README.md') $stage;" ^
    "Copy-Item (Join-Path $repo 'LICENSE') $stage;" ^
    "Add-Type -AssemblyName System.IO.Compression.FileSystem;" ^
    "[System.IO.Compression.ZipFile]::CreateFromDirectory($stage, $zipPath, [System.IO.Compression.CompressionLevel]::Optimal, $false);" ^
    "Remove-Item $stage -Recurse -Force;" ^
    "$hash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLower();" ^
    "Set-Content -Path $checksumPath -Value ($hash + '  ' + $zipName);" ^
    "$mb = [math]::Round((Get-Item $zipPath).Length / 1MB, 2);" ^
    "Write-Host ('Packaged: ' + $zipPath + ' (' + $mb + ' MB)');" ^
    "Write-Host ('SHA256:   ' + $hash);" ^
    "if ($env:PKG_NO_PUBLISH -ne '1') {" ^
    "  $gh = Get-Command gh -ErrorAction SilentlyContinue;" ^
    "  if (-not $gh) { throw 'GitHub CLI (gh) not found in PATH.' };" ^
    "  $title = 'rawsuite-starstacker-' + $ver;" ^
    "  Write-Host ('Tagging and pushing ' + $ver + '...');" ^
    "  $ErrorActionPreference = 'Continue';" ^
    "  git -C $repo tag -f $ver; if ($LASTEXITCODE -ne 0) { throw 'git tag failed' };" ^
    "  git -C $repo push origin main; if ($LASTEXITCODE -ne 0) { throw 'git push origin main failed' };" ^
    "  git -C $repo push -f origin $ver; if ($LASTEXITCODE -ne 0) { throw 'git push tag failed' };" ^
    "  $null = gh release view $ver --repo rakeshmalik91/rawsuite-starstacker 2>$null;" ^
    "  if ($LASTEXITCODE -eq 0) {" ^
    "    gh release upload $ver $zipPath $checksumPath --repo rakeshmalik91/rawsuite-starstacker --clobber; if ($LASTEXITCODE -ne 0) { throw 'gh release upload failed' };" ^
    "    gh release edit $ver --repo rakeshmalik91/rawsuite-starstacker --title $title; if ($LASTEXITCODE -ne 0) { throw 'gh release edit failed' };" ^
    "  } else {" ^
    "    gh release create $ver --repo rakeshmalik91/rawsuite-starstacker --title $title --generate-notes $zipPath $checksumPath; if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' };" ^
    "  }" ^
    "  Write-Host ('Published release: ' + $title + ' (' + $ver + ')');" ^
    "}"

if errorlevel 1 (
    echo [ERROR] Packaging failed.
    exit /b 1
)
exit /b 0
