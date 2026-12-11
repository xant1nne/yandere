@echo off
REM Config: Windows x64/MSVC; payload has no static TLS; loader embeds payload/runtime.
setlocal EnableExtensions
set "YANDERE_DESKTOP=%USERPROFILE%\OneDrive\Desktop"
cd /d "%~dp0"
cargo rustc --locked --release -p yandere -- -C prefer-dynamic -C link-arg=/NODEFAULTLIB:LIBCMT || exit /b 1
cargo build --locked --release -p yandere_loader --bin yandere_loader || exit /b 1
if not exist dist mkdir dist
copy /y target\release\yandere_loader.exe dist\yandere.exe >nul || exit /b 1
if not exist "%YANDERE_DESKTOP%\" exit /b 1
copy /y dist\yandere.exe "%YANDERE_DESKTOP%\yandere.exe" >nul || exit /b 1
echo Built dist\yandere.exe with payload and matching runtime embedded
echo Copied to "%YANDERE_DESKTOP%\yandere.exe"
endlocal
exit /b 0
