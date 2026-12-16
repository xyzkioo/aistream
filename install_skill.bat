@echo off
chcp 65001 >nul
set "REPO_DIR=%~dp0"
if "%REPO_DIR:~-1%"=="\" set "REPO_DIR=%REPO_DIR:~0,-1%"
set "SRC=%REPO_DIR%\skill\aistream-director\SKILL.md"
set "DST_DIR=%USERPROFILE%\.agents\skills\aistream-director"

if not exist "%DST_DIR%" mkdir "%DST_DIR%"
powershell -NoProfile -Command "(Get-Content -Raw -Encoding UTF8 '%SRC%').Replace('<AISTREAM_DIR>', '%REPO_DIR%') | Set-Content -NoNewline -Encoding UTF8 '%DST_DIR%\SKILL.md'"

echo.
echo 全局 Skill 已安装到 %DST_DIR%\SKILL.md
echo 已自动绑定本机目录: %REPO_DIR%
pause
