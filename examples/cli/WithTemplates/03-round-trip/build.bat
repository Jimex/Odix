@echo off
rem No --templates: build finds phrases.templates beside phrases.txt. Export writes the
rem templates back out as a folder, build picks that folder up again, and merge keeps them.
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

rem 1. Build: "Templates from phrases.templates" in the output.
"%ODIX%" build phrases.txt -o out\phrases.odix --title "Travel Phrases" --languages en,zh-Hans || exit /b 1

rem 2. Export: bare entries in out\edit\phrases.txt, the templates in out\edit\phrases.templates.
"%ODIX%" export out\phrases.odix -o out\edit\phrases.txt || exit /b 1
dir /b out\edit\phrases.templates

rem 3. Build the exported text again: the same pages, with no options.
"%ODIX%" build out\edit\phrases.txt -o out\again\phrases.odix || exit /b 1
"%ODIX%" lookup out\phrases.odix thanks --page > out\thanks.html || exit /b 1
"%ODIX%" lookup out\again\phrases.odix thanks --page > out\thanks-again.html || exit /b 1
fc /b out\thanks.html out\thanks-again.html >nul || (echo The pages differ & exit /b 1)
echo Same page after export and build

rem 4. Merge a changed entry: the templates stay as they were.
"%ODIX%" merge out\phrases.odix patch.txt --no-backup || exit /b 1
"%ODIX%" lookup out\phrases.odix goodbye --page || exit /b 1
exit /b 0
