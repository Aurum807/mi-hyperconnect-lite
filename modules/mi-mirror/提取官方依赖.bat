@echo off
chcp 65001 >nul
setlocal
set "SCRIPT_DIR=%~dp0"
set "EXTRACTOR=%SCRIPT_DIR%mi-mirror-extract.exe"
set "MANIFEST=%SCRIPT_DIR%module-manifest.json"

if not exist "%EXTRACTOR%" (
    echo [错误] 未找到 mi-mirror-extract.exe
    pause
    exit /b 1
)

if "%~1"=="" (
    echo 请将小米官方互联安装包 (.exe / .7z) 拖放到本脚本上，或在下方粘贴路径：
    set /p "SRC=安装包路径: "
) else (
    set "SRC=%~1"
)

set "SRC=%SRC:"=%"
if "%SRC%"=="" (
    echo [已取消] 未输入路径。
    pause
    exit /b 1
)

echo 正在提取并校验官方依赖（不会运行安装包）...
"%EXTRACTOR%" --source "%SRC%" --manifest "%MANIFEST%"
set "RC=%ERRORLEVEL%"
if "%RC%" NEQ "0" (
    echo.
    echo [提示] 如果您使用的是更新版本的小米官方安装包，可尝试使用 --allow-signed-newer 参数重新校验提取。
)
pause
exit /b %RC%
