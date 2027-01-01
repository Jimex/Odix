@echo off
rem A project from source text whose entries are JSON: import, check, build, look up.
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

rem 1. Import: verbs.meta.json, verbs.views and verbs.templates beside the text are used too,
rem    and verbs.css and knife.svg are packed.
"%ODIX%" project import source\verbs.txt out\verbs || exit /b 1

rem 2. Check: redirects, links, media, the views, and every entry against views\schema.json.
"%ODIX%" project check out\verbs\verbs.odixproj || exit /b 1

rem 3. Build, with full-text search, into out\verbs\build\release\1.
"%ODIX%" project build out\verbs\verbs.odixproj --profile release || exit /b 1

rem 4. The entries as they are stored, and the page a reader shows for "chop".
"%ODIX%" export out\verbs\build\release\1\verbs.odix -o out\export\verbs.txt || exit /b 1
findstr /b "{" out\export\verbs.txt
"%ODIX%" lookup out\verbs\build\release\1\verbs.odix chop --page > out\chop.html || exit /b 1
type out\chop.html
exit /b 0
