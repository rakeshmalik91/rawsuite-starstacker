@echo off
setlocal

set "OUTPUT_ZIP=rawsuite_starstacker.zip"

if exist "%OUTPUT_ZIP%" del /f /q "%OUTPUT_ZIP%"

powershell -NoProfile -ExecutionPolicy Bypass -Command ^
    "$root = (Get-Location).Path;" ^
    "$temp = Join-Path $env:TEMP ('rawsuite_export_' + [guid]::NewGuid());" ^
    "New-Item -ItemType Directory -Path $temp | Out-Null;" ^
    "$files = Get-ChildItem -Path $root -Recurse -File -Include *.md,*.rs | Where-Object { $_.FullName -notmatch '\\(target|\.git)\\' };" ^
    "foreach ($f in $files) {" ^
    "    $rel = $f.FullName.Substring($root.Length).TrimStart('\');" ^
    "    $dest = Join-Path $temp $rel;" ^
    "    $destDir = Split-Path $dest -Parent;" ^
    "    if (-not (Test-Path $destDir)) { New-Item -ItemType Directory -Path $destDir -Force | Out-Null }" ^
    "    Copy-Item -LiteralPath $f.FullName -Destination $dest;" ^
    "}" ^
    "if (Test-Path (Join-Path $temp '*')) {" ^
    "    Compress-Archive -Path (Join-Path $temp '*') -DestinationPath (Join-Path $root '%OUTPUT_ZIP%') -Force;" ^
    "    Write-Host 'Created %OUTPUT_ZIP% with' $files.Count 'files.';" ^
    "} else {" ^
    "    Write-Host 'No .md or .rs files found.';" ^
    "}" ^
    "Remove-Item -Path $temp -Recurse -Force;"

endlocal
