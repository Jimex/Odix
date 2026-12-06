@echo off
rem Markdown entries: templates give them CSS and a wrapper, which Markdown itself can't.
rem The style sheet is inline in page_head.html, so no resource ZIP is needed.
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
if not exist out mkdir out

"%ODIX%" build terms.txt -o out\terms.odix --format markdown --title "Computing Terms" ^
  --templates templates --force || exit /b 1

rem "indexes" is a redirect: the page shows the index entry, rendered from Markdown.
"%ODIX%" lookup out\terms.odix indexes --page > out\indexes.html || exit /b 1
type out\indexes.html
exit /b 0
