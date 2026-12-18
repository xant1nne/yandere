@echo off
REM Config: Windows x64/MSVC; payload has no static TLS; loader embeds payload/runtime and links CRT statically.
REM Note: the loader launches CS2 without -insecure (LAUNCH_INSECURE=false).
setlocal EnableExtensions
cd /d "%~dp0"
cargo rustc --locked --release -p yandere -- -C prefer-dynamic -C link-arg=/NODEFAULTLIB:LIBCMT || exit /b 1
cargo rustc --locked --release -p yandere_loader --bin yandere_loader -- -C target-feature=+crt-static || exit /b 1
if not exist dist mkdir dist
copy /y target\release\yandere_loader.exe dist\yandere.exe >nul || exit /b 1
echo Built dist\yandere.exe with payload and matching runtime embedded
if defined YANDERE_DESKTOP if exist "%YANDERE_DESKTOP%\" (
    copy /y dist\yandere.exe "%YANDERE_DESKTOP%\yandere.exe" >nul || exit /b 1
    echo Copied to "%YANDERE_DESKTOP%\yandere.exe"
)
endlocal
exit /b 0
