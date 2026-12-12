@echo off
rem Installs Rust (if missing), builds audioM and opens it.
setlocal
cd /d "%~dp0"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

where cargo >nul 2>nul
if not errorlevel 1 goto have_rust
echo Rust is not installed. Downloading the installer...
curl -fL -o "%TEMP%\rustup-init.exe" https://win.rustup.rs/x86_64
if errorlevel 1 goto fail
"%TEMP%\rustup-init.exe" -y --profile minimal
if errorlevel 1 goto fail

:have_rust
rem The GNU build of Rust needs binutils (dlltool), which is often missing.
rem Use it only when it is complete, otherwise switch to MSVC.
rustc -vV | findstr /c:"windows-msvc" >nul
if not errorlevel 1 goto have_msvc
where dlltool >nul 2>nul
if not errorlevel 1 goto build
echo Switching Rust from the GNU build to the MSVC build...
rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal
if errorlevel 1 goto no_msvc
rustup default stable-x86_64-pc-windows-msvc
if errorlevel 1 goto no_msvc

:have_msvc
rem Rust for MSVC needs the Microsoft C++ build tools.
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" goto get_tools
set "VSPATH="
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSPATH=%%i"
if defined VSPATH goto build

:get_tools
echo The Microsoft C++ build tools are missing (several GB, takes a while). Installing...
curl -fL -o "%TEMP%\vs_BuildTools.exe" https://aka.ms/vs/17/release/vs_BuildTools.exe
if errorlevel 1 goto fail
"%TEMP%\vs_BuildTools.exe" --passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended
if errorlevel 3011 goto fail
if errorlevel 3010 goto reboot
if errorlevel 1 goto fail

:build
echo Building (the first time takes a few minutes)...
cargo build --release --locked
if errorlevel 1 goto fail
copy /y target\release\audiom.exe audioM.exe >nul
if errorlevel 1 goto locked
start "" audioM.exe
exit /b 0

:reboot
echo Restart your computer and run install.bat again.
pause
exit /b 0

:locked
echo Close the audioM that is open and run install.bat again.
pause
exit /b 1

:no_msvc
echo.
echo Could not install the MSVC build of Rust.
echo Install the Microsoft C++ build tools by hand (see README) and run install.bat again.
pause
exit /b 1

:fail
echo.
echo Something failed. See the message above.
pause
exit /b 1
