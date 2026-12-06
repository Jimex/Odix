@echo off
rem Entries don't have to be HTML: --format text or markdown stores them as written, and readers
rem turn them into HTML when they show them.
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

rem Plain text: line breaks are kept, and < and & are escaped.
"%ODIX%" build notes.txt -o out\notes.odix --format text --title "Sea Notes" --force || exit /b 1
"%ODIX%" lookup out\notes.odix current --html || exit /b 1
"%ODIX%" lookup out\notes.odix tide || exit /b 1

rem Markdown: CommonMark, with entry:// links to other headwords.
"%ODIX%" build glossary.txt -o out\glossary.odix --format markdown --title "Sea Glossary" --force || exit /b 1
"%ODIX%" lookup out\glossary.odix tide --html || exit /b 1
"%ODIX%" lookup out\glossary.odix tide || exit /b 1
exit /b 0
