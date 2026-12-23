@echo off
setlocal
cd /d "%~dp0"

if not exist "pc-pen-tablet.exe" (
  echo [ERROR] pc-pen-tablet.exe not found in %CD%
  pause
  exit /b 1
)

if not exist "certs\cert.pem" (
  echo [ERROR] TLS certificate not found: certs\cert.pem
  echo Run: powershell -ExecutionPolicy Bypass -File scripts\setup-certs.ps1
  pause
  exit /b 1
)

pc-pen-tablet.exe
if errorlevel 1 (
  echo.
  echo [ERROR] Server exited with code %ERRORLEVEL%.
  pause
)
