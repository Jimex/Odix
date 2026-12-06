@echo off
rem Resources: style sheets, pictures and sounds go into <name>.res.zip beside the .odix file.
rem Links to them are rewritten to res:// (sound:// too), which readers serve from the ZIP.
setlocal
cd /d "%~dp0"
call ..\..\odix-cli.bat || exit /b 1
for /f "tokens=2 delims=:" %%a in ('chcp') do set "CP=%%a"
chcp 65001 >nul
call :main
set "RC=%errorlevel%"
chcp %CP% >nul
exit /b %RC%

:main
if exist out rmdir /s /q out
mkdir out

rem --resources takes folders, ZIPs, MDD files or MDX files (their MDD files and loose files).
"%ODIX%" build shapes.txt -o out\shapes.odix --title "Shapes" --resources res || exit /b 1

rem The ZIP's files, and a check that each one reads and that the ZIP belongs to this .odix
rem (its comment holds the file's UUID).
"%ODIX%" res list out\shapes.res.zip || exit /b 1
"%ODIX%" res verify out\shapes.res.zip --for out\shapes.odix || exit /b 1

rem The links as stored: res://img/circle.svg and res://audio/ding.wav.
"%ODIX%" lookup out\shapes.odix circle --page || exit /b 1

rem Resources can also be packed on their own, and extracted again.
"%ODIX%" res pack res -o out\packed.zip || exit /b 1
"%ODIX%" res extract out\packed.zip -o out\extracted || exit /b 1
exit /b 0
