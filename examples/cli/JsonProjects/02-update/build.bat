@echo off
rem Changes from two sides: a reader's edits, and a newer version of the source.
rem The source is that of 01-first-project.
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

"%ODIX%" project import ..\01-first-project\source\verbs.txt out\verbs || exit /b 1

rem 1. A patch, as DictTango exports it: a new example for "simmer".
"%ODIX%" project update out\verbs\verbs.odixproj edits.jsonl || exit /b 1

rem 2. What a newer source would change: "boil" has another example, "steam" is new, and
rem    "simmer" was changed on both sides, so yours is kept and it is listed as a conflict.
"%ODIX%" project update out\verbs\verbs.odixproj newer\verbs.txt --newer --dry-run || exit /b 1

rem 3. Take it.
"%ODIX%" project update out\verbs\verbs.odixproj newer\verbs.txt --newer || exit /b 1

rem 4. Build, and look at the three words.
"%ODIX%" project check out\verbs\verbs.odixproj || exit /b 1
"%ODIX%" project build out\verbs\verbs.odixproj || exit /b 1
for %%w in (boil simmer steam) do (
  "%ODIX%" lookup out\verbs\build\draft\1\verbs.odix %%w || exit /b 1
)
exit /b 0
