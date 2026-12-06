@echo off
rem Without given templates, build finds them in the entries: the <link> every entry starts with
rem goes to page_head, and the text every entry starts and ends with becomes the entry header
rem and footer. --no-templates keeps everything in the entries.
setlocal
cd /d "%~dp0"
call ..\..\odix-cli.bat || exit /b 1
if exist out rmdir /s /q out
mkdir out

rem 1. Found in the entries: see "page head" and "entry header/footer" in the report.
"%ODIX%" build colours.txt -o out\found\colours.odix --title "Colours" --resources res || exit /b 1
"%ODIX%" info out\found\colours.odix | findstr templates
"%ODIX%" lookup out\found\colours.odix red --page || exit /b 1

rem 2. Nothing moved: every entry keeps its <link> and wrapper.
"%ODIX%" build colours.txt -o out\inline\colours.odix --title "Colours" --resources res --no-templates || exit /b 1
"%ODIX%" info out\inline\colours.odix | findstr templates

rem 3. The same dictionary with given templates: given\templates holds the parts as files and
rem    given\colours.txt the entries without them. Placeholders such as {{headword}} need this
rem    way: they are never found in the entries.
"%ODIX%" build given\colours.txt -o out\given\colours.odix --title "Colours" --resources res ^
  --templates given\templates || exit /b 1
"%ODIX%" lookup out\given\colours.odix red --page || exit /b 1
exit /b 0
