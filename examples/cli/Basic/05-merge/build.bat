@echo off
rem Changing a dictionary: merge applies patches and rebuilds the file, keeping its UUID, settings
rem and resource ZIP, and the old file as <name>.odix.bak.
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
"%ODIX%" build fruit.txt -o out\fruit.odix --title "Fruit" || exit /b 1

rem base_hash identifies an entry's current text; patch.jsonl uses the one shown for apple.
"%ODIX%" lookup out\fruit.odix apple || exit /b 1

rem Two patches, applied in order:
rem   patch.txt   (MDict source text) replaces cherry, adds mango, deletes plum and its redirect.
rem   patch.jsonl (JSON Lines)        replaces apple, deletes the second bank, adds a note to
rem                                   lemon, adds lime and a redirect from apples.
"%ODIX%" merge out\fruit.odix patch.txt patch.jsonl --dry-run || exit /b 1
"%ODIX%" merge out\fruit.odix patch.txt patch.jsonl || exit /b 1

for %%w in (apples bank cherry lemon lime mango plum damson) do "%ODIX%" lookup out\fruit.odix %%w
dir /b out

rem Applying patch.jsonl again: apple's base_hash no longer matches, so that change is a conflict
rem and skipped (--force applies it anyway, --strict writes nothing).
"%ODIX%" merge out\fruit.odix patch.jsonl --dry-run || exit /b 1
exit /b 0
