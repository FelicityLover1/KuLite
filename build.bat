@echo off
setlocal
pushd "%~dp0"

where cargo >nul 2>nul
if %errorlevel% neq 0 (
    if exist "C:\ProgramData\rust\.cargo\bin\cargo.exe" (
        set "RUSTUP_HOME=C:\ProgramData\rust\.rustup"
        set "CARGO_HOME=C:\ProgramData\rust\.cargo"
        set "PATH=C:\ProgramData\rust\.cargo\bin;C:\ProgramData\rust\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;%PATH%"
        set "RUSTFLAGS=-C link-self-contained=yes"
    )
)

cargo build --release
if %errorlevel%==0 (
    if defined CARGO_TARGET_DIR (
        copy /y "%CARGO_TARGET_DIR%\release\kulite.exe" "..\KuLite.exe" >nul
    ) else (
        copy /y "target\release\kulite.exe" "..\KuLite.exe" >nul
    )
    echo Build succeeded: KuLite.exe updated.
)
popd
pause
