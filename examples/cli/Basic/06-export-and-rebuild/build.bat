@echo off
rem A dictionary's settings, and export: ODIX back to MDict source text with a settings file,
rem which build reads to make the same dictionary again.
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

rem 1. Build with settings: title, description, languages, author, licence and key rules.
"%ODIX%" build verbs.txt -o out\verbs.odix --title "Little Verb Book" --description-file about.html ^
  --languages en --author "odix examples" --licence "CC0-1.0" --strip-chars "-" || exit /b 1
"%ODIX%" lookup out\verbs.odix setup || exit /b 1

rem 2. Export: out\text\verbs.txt holds the entries, verbs.meta.json the settings.
"%ODIX%" export out\verbs.odix -o out\text\verbs.txt || exit /b 1
type out\text\verbs.meta.json
echo.

rem 3. Build the text again: verbs.meta.json is found beside it, so no options are needed.
"%ODIX%" build out\text\verbs.txt -o out\again\verbs.odix || exit /b 1
"%ODIX%" info out\again\verbs.odix | findstr /c:"title" /c:"description" /c:"author" /c:"licence" /c:"keys "

rem 4. --like takes the same settings from an existing ODIX file instead.
"%ODIX%" build verbs.txt -o out\like\verbs.odix --like out\verbs.odix || exit /b 1
"%ODIX%" lookup out\like\verbs.odix setup || exit /b 1
exit /b 0
