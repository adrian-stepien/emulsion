@echo off
setlocal
if not "%~1"=="" (
    echo Usage: build.cmd 1>&2
    exit /b 2
)
pushd "%~dp0" || exit /b 1
call :build
set "result=%errorlevel%"
popd
exit /b %result%

:build
set "host="
for /f %%i in ('rustc --print host-tuple') do set "host=%%i"
if not defined host exit /b 1
if not defined CARGO_TARGET_DIR set "CARGO_TARGET_DIR=desktop\target"
cargo build --locked --release --bin emulsion --manifest-path desktop\Cargo.toml --target "%host%" || exit /b 1
if not exist "dist\" mkdir "dist" || exit /b 1
if exist "dist\emulsion.exe\" (
    echo Cannot replace dist\emulsion.exe because it is a directory. 1>&2
    exit /b 1
)
copy /Y /B "desktop\THIRD-PARTY-NOTICES.txt" "dist\THIRD-PARTY-NOTICES.txt" >nul || exit /b 1
copy /Y /B "%CARGO_TARGET_DIR%\%host%\release\emulsion.exe" "dist\emulsion.exe" >nul || exit /b 1
echo "%CD%\dist\emulsion.exe"
exit /b 0
