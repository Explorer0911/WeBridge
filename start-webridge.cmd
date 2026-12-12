@echo off
setlocal EnableExtensions EnableDelayedExpansion
set "PROJECT_DIR=%~dp0"
if "%PROJECT_DIR:~-1%"=="\" set "PROJECT_DIR=%PROJECT_DIR:~0,-1%"
cd /d "%PROJECT_DIR%"

set "CHECK_ONLY=0"
set "PRINT_COMMAND=0"
set "SKIP_RUNTIME=0"
if not defined NO_PAUSE set "NO_PAUSE=0"

:parse_args
if "%~1"=="" goto args_done
if /i "%~1"=="--check" set "CHECK_ONLY=1"
if /i "%~1"=="--print-command" set "PRINT_COMMAND=1"
if /i "%~1"=="--skip-runtime" set "SKIP_RUNTIME=1"
if /i "%~1"=="--no-pause" set "NO_PAUSE=1"
shift
goto parse_args

:args_done
call :ensure_path
call :check
if errorlevel 1 (
  set "ERR_CODE=!ERRORLEVEL!"
  echo.
  echo WeBridge prerequisites are incomplete ^(code !ERR_CODE!^). Fix the error above and retry.
  if /i not "!NO_PAUSE!"=="1" pause
  exit /b !ERR_CODE!
)

if "%CHECK_ONLY%"=="1" exit /b 0
if "%PRINT_COMMAND%"=="1" (
  echo node scripts\start-webridge-dev.mjs
  exit /b 0
)

if not exist "node_modules\@tauri-apps\cli\tauri.js" (
  echo [INFO] Installing local dependencies with npm ci...
  call npm ci
  if errorlevel 1 (
    set "RESULT=!ERRORLEVEL!"
    echo [ERROR] npm ci failed with code !RESULT!.
    if /i not "!NO_PAUSE!"=="1" pause
    exit /b !RESULT!
  )
)

echo [INFO] Starting WeBridge development app...
node scripts\start-webridge-dev.mjs
set "RESULT=%ERRORLEVEL%"
if not "%RESULT%"=="0" (
  echo.
  echo [ERROR] WeBridge exited with code %RESULT%.
  if /i not "%NO_PAUSE%"=="1" pause
)
exit /b %RESULT%

:ensure_path
if exist "%ProgramFiles%\nodejs\node.exe" set "PATH=%ProgramFiles%\nodejs;%PATH%"
if exist "%LOCALAPPDATA%\Programs\nodejs\node.exe" set "PATH=%LOCALAPPDATA%\Programs\nodejs;%PATH%"
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
exit /b 0

:check
where node >nul 2>nul || (echo [ERROR] Node.js is not available on PATH. & exit /b 10)
where npm >nul 2>nul || (echo [ERROR] npm is not available on PATH. & exit /b 11)
where cargo >nul 2>nul || (echo [ERROR] Cargo is not available on PATH. & exit /b 12)
if not exist "package.json" (echo [ERROR] package.json is missing. & exit /b 13)
if not exist "src-tauri\Cargo.toml" (echo [ERROR] src-tauri\Cargo.toml is missing. & exit /b 14)
if /i "%SKIP_RUNTIME%"=="1" (
  echo [WARN] Skipping bundled runtime check ^(--skip-runtime^).
  echo WEBRIDGE_LAUNCHER_CHECK=PASS
  exit /b 0
)
if not exist "runtime\python\python.exe" (
  echo [WARN] Bundled Python runtime is missing: runtime\python\python.exe
)
if not exist "runtime\coding-tools-mcp\coding_tools_mcp\__init__.py" (
  echo [WARN] Bundled coding-tools runtime is missing: runtime\coding-tools-mcp
)
echo WEBRIDGE_LAUNCHER_CHECK=PASS
exit /b 0
