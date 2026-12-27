# Starts a built program on Windows and checks that it stays open without a failure in its log.
# Leaves a screenshot, the output and the log in start-check/.
param(
  [Parameter(Mandatory = $true)][string]$Program,
  # The version the app must report, when given.
  [string]$Version = ''
)
$ErrorActionPreference = 'Stop'
$root = (Get-Location).Path
$checkDir = Join-Path $root 'start-check'
New-Item -ItemType Directory -Path $checkDir -Force | Out-Null

$app = $null
$failed = $false
$reported = $false
try {
  try {
    Set-DisplayResolution -Width 1920 -Height 1080 -Force -ErrorAction Stop
  } catch {
    Write-Warning "Could not set display resolution: $_"
  }

  $stdout = Join-Path $checkDir 'stdout.log'
  $stderr = Join-Path $checkDir 'stderr.log'
  $exe = (Resolve-Path $Program).Path
  $app = Start-Process -FilePath $exe -WorkingDirectory $root -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru

  Start-Sleep -Seconds 20

  $screenshotOk = $true
  $screenshotError = ''
  $screenshotPath = Join-Path $checkDir 'screenshot.png'
  try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    try {
      $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
      $bitmap.Save($screenshotPath, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
      $graphics.Dispose()
      $bitmap.Dispose()
    }
  } catch {
    $screenshotOk = $false
    $screenshotError = "$_"
  }
  if (-not (Test-Path $screenshotPath)) {
    $screenshotOk = $false
    if (-not $screenshotError) { $screenshotError = 'screenshot.png was not written' }
  }

  $app.Refresh()
  if ($app.HasExited) {
    Write-Host "App exited with code $($app.ExitCode)"
    Write-Host '--- stdout ---'
    if (Test-Path $stdout) { Get-Content $stdout }
    Write-Host '--- stderr ---'
    if (Test-Path $stderr) { Get-Content $stderr }
    $failed = $true
  } else {
    Write-Host "App is running (pid $($app.Id))"
  }

  $logDir = Join-Path (Join-Path (Join-Path $env:APPDATA 'eve-means-of-profit') 'data') 'logs'
  $logs = @()
  if (Test-Path $logDir) {
    $logs = @(Get-ChildItem -Path $logDir -Filter 'start-*.log' -File)
  }
  if ($logs.Count -eq 0) {
    Write-Host "No app log file found in $logDir"
    $failed = $true
  } else {
    foreach ($log in $logs) {
      Copy-Item -Path $log.FullName -Destination $checkDir -Force
      # A failed start keeps the process alive behind a message box.
      $lines = Get-Content -Path $log.FullName
      foreach ($line in $lines) {
        if ($line.Contains("EVE Means of Profit $Version started on ")) {
          $reported = $true
        }
        if ($line -match '^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} panic( |$)' -or $line.Contains('The app could not start')) {
          Write-Host "Log failure: $line"
          $failed = $true
        }
      }
    }
  }

  if ($Version -and -not $reported) {
    Write-Host "The app did not start as version $Version"
    $failed = $true
  }

  if (-not $screenshotOk) {
    Write-Host "Screenshot failed: $screenshotError"
    # A release is judged by the program alone: a build machine that takes no pictures must not stop it.
    if (-not $Version) {
      $failed = $true
    }
  }
} finally {
  if ($null -ne $app) {
    $app.Refresh()
    if (-not $app.HasExited) {
      Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
      $app.WaitForExit()
    }
  }
}

if ($failed) {
  exit 1
}
