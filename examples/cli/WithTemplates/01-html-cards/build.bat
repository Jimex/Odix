@echo off
rem HTML entries in cards: all five template parts, given with --templates.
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

"%ODIX%" build fruit.txt -o out\fruit.odix --title "Fruit Glossary" --languages en ^
  --templates templates --resources res --force || exit /b 1

"%ODIX%" info out\fruit.odix | findstr "title templates resources"
rem The page a reader shows for "apples" (a redirect to apple), placeholders filled in.
"%ODIX%" lookup out\fruit.odix apples --page > out\apples.html || exit /b 1
type out\apples.html
exit /b 0
