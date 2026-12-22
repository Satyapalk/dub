@echo off
title Build ai-dub GPUI Desktop App (Release .exe)
echo ========================================================
echo Building ai-dub GPUI Desktop App (Release Mode)...
echo ========================================================
cd /d "%~dp5"
cd /d "%~dp0"

echo [1/2] Cleaning previous incremental build artifacts if needed...
cargo clean -p ai-dub-app

echo [2/2] Compiling optimized release binary...
cargo build --release -p ai-dub-app

if %errorlevel% neq 0 (
    echo.
    echo [ERROR] Build failed! Please check the error messages above.
    pause
    exit /b %errorlevel%
)

echo.
echo ========================================================
echo BUILD SUCCESSFUL!
echo ========================================================
echo Your standalone executable is ready at:
echo   D:\satya project\ai ch movice\ai-dub\target\release\ai-dub-desktop.exe
echo.
pause
