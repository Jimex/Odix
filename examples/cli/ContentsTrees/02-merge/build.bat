@echo off
rem What becomes of contents trees when a dictionary is changed. The source is that of
rem 01-contents-file.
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
"%ODIX%" build ..\01-contents-file\garden.txt -o out\garden.odix --title "Garden Words" || exit /b 1

rem 1. patch.txt replaces tomato, deletes mint and adds pumpkin. The node of tomato leads to the
rem    new text; that of mint becomes a heading, which the report says.
"%ODIX%" merge out\garden.odix patch.txt || exit /b 1

rem 2. The trees as they are now: "mint" has no entry any more.
"%ODIX%" export out\garden.odix -o out\export\garden.txt || exit /b 1
type out\export\garden.toc.json
exit /b 0
