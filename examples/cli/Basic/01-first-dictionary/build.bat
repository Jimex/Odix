@echo off
rem The first dictionary: build it from MDict source text, then look at it.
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

rem Build: each entry is a headword line, its HTML, then </>. @@@LINK= makes a redirect.
"%ODIX%" build animals.txt -o out\animals.odix --title "Animals" --languages en --force || exit /b 1

rem What is in the file: title, key rules, sections.
"%ODIX%" info out\animals.odix || exit /b 1

rem A headword with two entries, and the word list for a prefix, as the app lists it.
"%ODIX%" lookup out\animals.odix bat || exit /b 1
"%ODIX%" lookup out\animals.odix ca --prefix 10 || exit /b 1

rem A redirect: "kitten" finds the cat entry. --page prints the whole page a reader shows.
"%ODIX%" lookup out\animals.odix kitten || exit /b 1
"%ODIX%" lookup out\animals.odix kitten --page || exit /b 1

rem A word that isn't there: the nearest words of the word list are suggested.
"%ODIX%" lookup out\animals.odix hors || exit /b 1

rem Check every entry and key, and the section checksums.
"%ODIX%" verify out\animals.odix || exit /b 1
exit /b 0
