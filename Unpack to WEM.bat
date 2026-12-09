@echo off
cd /d "%~dp0"

set "UNPACKER=wwise-unpacker.exe"
if not exist "%UNPACKER%" set "UNPACKER=target\release\wwise-unpacker.exe"
if not exist "%UNPACKER%" (
    echo wwise-unpacker.exe not found. Put it next to this file or build it with: cargo build --release
    pause
    exit /b 1
)

"%UNPACKER%" unpack --wem "Game Files" --output "Result"

echo -------------------------------------------------------------
echo Unpack finished! Files should be in the 'Result' folder
echo -------------------------------------------------------------
pause
