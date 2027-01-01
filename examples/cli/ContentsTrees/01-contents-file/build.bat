@echo off
rem Contents trees from a JSON file: build, see them, write them out again, and what is reported.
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

rem 1. garden.toc.json beside the source is found by its name.
"%ODIX%" build garden.txt -o out\garden.odix --title "Garden Words" || exit /b 1

rem 2. The trees, with the number of their nodes.
"%ODIX%" info out\garden.odix || exit /b 1

rem 3. export writes the trees as out/export/garden.toc.json, and build makes the same of them.
"%ODIX%" export out\garden.odix -o out\export\garden.txt || exit /b 1
type out\export\garden.toc.json
"%ODIX%" build out\export\garden.txt -o out\again.odix || exit /b 1

rem 4. A file named with --toc counts instead. Nodes that lead nowhere are reported, and the
rem    dictionary is built all the same.
"%ODIX%" build garden.txt -o out\mistakes.odix --toc mistakes.toc.json || exit /b 1

rem 5. The contents of an EPUB 2 book.
"%ODIX%" build garden.txt -o out\ncx.odix --toc garden.ncx || exit /b 1
"%ODIX%" info out\ncx.odix || exit /b 1
exit /b 0
