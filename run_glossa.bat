@echo off
setlocal
set "EXE_MSVC=%~dp0target\release\glossa-rs.exe"
set "EXE_GNULLVM=%~dp0target\x86_64-pc-windows-gnullvm\release\glossa-rs.exe"

if exist "%EXE_MSVC%" (
    start "" "%EXE_MSVC%" %*
    goto :eof
)
if exist "%EXE_GNULLVM%" (
    start "" "%EXE_GNULLVM%" %*
    goto :eof
)

echo Building glossa-rs release binary...
pushd "%~dp0"
cargo build --release
set "BUILD_ERR=%ERRORLEVEL%"
popd
if not "%BUILD_ERR%"=="0" exit /b %BUILD_ERR%

if exist "%EXE_MSVC%" (
    start "" "%EXE_MSVC%" %*
) else if exist "%EXE_GNULLVM%" (
    start "" "%EXE_GNULLVM%" %*
) else (
    echo Error: built executable not found under target\.
    exit /b 1
)
endlocal
