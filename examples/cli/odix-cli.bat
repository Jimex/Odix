@echo off
rem Called by the example scripts: sets ODIX to the odix-cli to run.
rem Order: %ODIX_CLI%, odix-cli on the PATH, then this workspace's target\release or target\debug.
set "ODIX="
if defined ODIX_CLI (
  set "ODIX=%ODIX_CLI%"
  exit /b 0
)
where odix-cli >nul 2>&1 && (
  set "ODIX=odix-cli"
  exit /b 0
)
for %%c in ("%~dp0..\..\target\release\odix-cli.exe" "%~dp0..\..\target\debug\odix-cli.exe") do (
  if not defined ODIX if exist "%%~c" set "ODIX=%%~fc"
)
if not defined ODIX (
  echo odix-cli not found: build it with "cargo build --release -p odix-tools" or set ODIX_CLI 1>&2
  exit /b 1
)
exit /b 0
