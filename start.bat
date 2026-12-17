@echo off
chcp 65001 >nul
cd /d "%~dp0"
echo 正在启动 AIStream...
start "" /min cmd /c "timeout /t 2 /nobreak >nul & start https://127.0.0.1:8443/"
python server.py %*
pause
