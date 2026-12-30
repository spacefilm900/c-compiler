@echo off
setlocal
if defined HCC_BIN (set "HCC=%HCC_BIN%") else (set "HCC=%~dp0..\build\hcc.exe")
for %%A in (%*) do (
  if "%%~A"=="--help" goto passthrough
  if "%%~A"=="-h" goto passthrough
  if "%%~A"=="--version" goto passthrough
  if "%%~A"=="--dump-ir" goto passthrough
  if "%%~A"=="-E" goto passthrough
  if "%%~A"=="--link" goto passthrough
  if "%%~A"=="-c" goto passthrough
  if "%%~A"=="-S" goto passthrough
  if "%%~A"=="--backend" goto passthrough
  echo %%~A| findstr /b /c:"--backend=" >nul && goto passthrough
)
"%HCC%" --dump-ir %*
exit /b %ERRORLEVEL%
:passthrough
"%HCC%" %*
exit /b %ERRORLEVEL%
