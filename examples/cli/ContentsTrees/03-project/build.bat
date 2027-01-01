@echo off
rem Contents trees in a dictionary project. The source is that of 01-contents-file.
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

rem 1. An import takes the trees too. In the project they are in the database, not in a file.
"%ODIX%" project import ..\01-contents-file\garden.txt out\garden || exit /b 1
"%ODIX%" project toc out\garden\garden.odixproj || exit /b 1

rem 2. Write them to a file, to edit it.
"%ODIX%" project toc out\garden\garden.odixproj --get out\garden.toc.json || exit /b 1

rem 3. Put the trees of another file in their place. Nothing has the word "pumpkin" yet.
"%ODIX%" project toc out\garden\garden.odixproj --set seasons.toc.json || exit /b 1

rem 4. The check lists that node, and the links to the nodes that are gone. So it fails.
"%ODIX%" project check out\garden\garden.odixproj

rem 5. Back to the first trees, and build.
"%ODIX%" project toc out\garden\garden.odixproj --set out\garden.toc.json || exit /b 1
"%ODIX%" project check out\garden\garden.odixproj || exit /b 1
"%ODIX%" project build out\garden\garden.odixproj || exit /b 1
"%ODIX%" info out\garden\build\draft\1\garden.odix || exit /b 1
exit /b 0
