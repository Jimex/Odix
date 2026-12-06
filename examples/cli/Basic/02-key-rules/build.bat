@echo off
rem Key rules: how a typed word is matched to a headword. Case is folded by default; accents,
rem spaces and punctuation are kept, except the characters given with --strip-chars.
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

rem 1. The defaults: "rome" and "NEW YORK" find their entries, "email" and "Sao Paulo" don't.
rem    (build.sh also shows that the accented spelling finds it. This script keeps to
rem    ASCII: cmd reads a batch file in the system code page, not UTF-8.)
"%ODIX%" build places.txt -o out\default.odix --force || exit /b 1
for %%w in (rome "NEW YORK" email "Sao Paulo") do "%ODIX%" lookup out\default.odix %%w

rem 2. --strip-chars "-": keys ignore hyphens, so "email" finds e-mail.
"%ODIX%" build places.txt -o out\no-hyphens.odix --strip-chars "-" --force || exit /b 1
"%ODIX%" lookup out\no-hyphens.odix email || exit /b 1

rem 3. --casefold none: case matters, so "rome" finds nothing and "Rome" finds the entry.
"%ODIX%" build places.txt -o out\case.odix --casefold none --force || exit /b 1
"%ODIX%" lookup out\case.odix rome || exit /b 1
"%ODIX%" lookup out\case.odix Rome || exit /b 1
exit /b 0
