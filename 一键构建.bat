@echo off
chcp 65001 >nul
setlocal EnableExtensions EnableDelayedExpansion
set "PROJECT_DIR=%~dp0"
if "%PROJECT_DIR:~-1%"=="\" set "PROJECT_DIR=%PROJECT_DIR:~0,-1%"
cd /d "%PROJECT_DIR%"

set "SKIP_TESTS=0"
set "SKIP_BUILD_EXE=0"
if not defined NO_PAUSE set "NO_PAUSE=0"

:parse_args
if "%~1"=="" goto args_done
if /i "%~1"=="--skip-tests" set "SKIP_TESTS=1"
if /i "%~1"=="--no-exe" set "SKIP_BUILD_EXE=1"
if /i "%~1"=="--no-pause" set "NO_PAUSE=1"
shift
goto parse_args

:args_done
where node >nul 2>nul || call :fail 10 "Node.js not found"
if errorlevel 1 exit /b %ERRORLEVEL%
where npm >nul 2>nul || call :fail 11 "npm not found"
if errorlevel 1 exit /b %ERRORLEVEL%
where cargo >nul 2>nul || call :fail 12 "cargo not found"
if errorlevel 1 exit /b %ERRORLEVEL%

set "NEED_NPM_CI=0"
if not exist "node_modules\typescript\bin\tsc" set "NEED_NPM_CI=1"
if not exist "node_modules\vite\bin\vite.js" set "NEED_NPM_CI=1"
if "%NEED_NPM_CI%"=="1" (
  echo [INFO] Installing local dependencies with npm ci...
  call npm ci
  if errorlevel 1 call :fail !ERRORLEVEL! "npm ci failed"
  if errorlevel 1 exit /b !ERRORLEVEL!
)

if "%SKIP_TESTS%"=="0" (
  call npm test -- --run
  if errorlevel 1 call :fail !ERRORLEVEL! "Frontend tests failed"
  if errorlevel 1 exit /b !ERRORLEVEL!

  node scripts\prepare-lb018-resources.mjs --portable-resources-only --if-missing
  if errorlevel 1 call :fail !ERRORLEVEL! "Resource preparation failed"
  if errorlevel 1 exit /b !ERRORLEVEL!

  cargo test --manifest-path src-tauri\Cargo.toml --lib web_bridge -- --quiet
  if errorlevel 1 call :fail !ERRORLEVEL! "Rust web_bridge tests failed"
  if errorlevel 1 exit /b !ERRORLEVEL!
)

if "%SKIP_BUILD_EXE%"=="0" (
  call npm run build:exe
  if errorlevel 1 call :fail !ERRORLEVEL! "Portable EXE build failed"
  if errorlevel 1 exit /b !ERRORLEVEL!
  echo [DONE] Portable executable: %PROJECT_DIR%\..\Portable\WeBridge.exe
) else (
  call npm run build
  if errorlevel 1 call :fail !ERRORLEVEL! "Frontend build failed"
  if errorlevel 1 exit /b !ERRORLEVEL!
  echo [DONE] Frontend build completed ^(--no-exe^).
)

if /i not "%NO_PAUSE%"=="1" pause
exit /b 0

:fail
set "FAIL_CODE=%~1"
echo [ERROR] %~2 ^(code %FAIL_CODE%^)
if /i not "%NO_PAUSE%"=="1" pause
exit /b %FAIL_CODE%
