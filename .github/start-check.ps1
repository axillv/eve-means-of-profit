# Starts a built program on Windows and checks that it stays open without a failure in its log.
# Leaves a screenshot, the output and the log in start-check/.
param(
  [Parameter(Mandatory = $true)][string]$Program,
  # The version the app must report, when given.
  [string]$Version = '',
  # Starts the app with a panic at start, and checks that the failure box is shown.
  [switch]$PanicAtStart
)
$ErrorActionPreference = 'Stop'
$root = (Get-Location).Path
$checkDir = Join-Path $root 'start-check'
if ($PanicAtStart) { $checkDir = Join-Path $checkDir 'panic' }
New-Item -ItemType Directory -Path $checkDir -Force | Out-Null

# Reads the PE headers of a 64-bit program: the subsystem, the sections and the bytes.
function Read-Pe([string]$Path) {
  $bytes = [System.IO.File]::ReadAllBytes($Path)
  $pe = [BitConverter]::ToInt32($bytes, 0x3C)
  $optional = $pe + 24
  if ([BitConverter]::ToUInt16($bytes, $optional) -ne 0x20B) {
    throw "$Path is not a 64-bit program"
  }
  $count = [BitConverter]::ToUInt16($bytes, $pe + 6)
  $optionalSize = [BitConverter]::ToUInt16($bytes, $pe + 20)
  $sections = @(for ($i = 0; $i -lt $count; $i++) {
    $s = $optional + $optionalSize + 40 * $i
    [pscustomobject]@{
      VirtualSize = [int64][BitConverter]::ToUInt32($bytes, $s + 8)
      Address = [int64][BitConverter]::ToUInt32($bytes, $s + 12)
      RawSize = [int64][BitConverter]::ToUInt32($bytes, $s + 16)
      RawPointer = [int64][BitConverter]::ToUInt32($bytes, $s + 20)
    }
  })
  [pscustomobject]@{
    Bytes = $bytes
    Optional = $optional
    Subsystem = [BitConverter]::ToUInt16($bytes, $optional + 68)
    Sections = $sections
  }
}

# Turns a relative virtual address into a file offset, using the section that holds it.
function Get-FileOffset($Sections, [int64]$Rva) {
  foreach ($s in $Sections) {
    $size = [Math]::Max($s.VirtualSize, $s.RawSize)
    if ($Rva -ge $s.Address -and $Rva -lt ($s.Address + $size)) {
      return $Rva - $s.Address + $s.RawPointer
    }
  }
  throw "Address $Rva is not in any section"
}

function Read-AsciiZ($Bytes, [int64]$Offset) {
  $end = $Offset
  while ($Bytes[$end] -ne 0) { $end++ }
  [System.Text.Encoding]::ASCII.GetString($Bytes, [int]$Offset, [int]($end - $Offset))
}

# Names the DLLs a program imports, both at load time and with a delay.
function Get-ImportedDlls([string]$Path) {
  $pe = Read-Pe $Path
  $bytes = $pe.Bytes
  $names = @()
  $importRva = [BitConverter]::ToUInt32($bytes, $pe.Optional + 120)
  if ($importRva -ne 0) {
    $offset = Get-FileOffset $pe.Sections $importRva
    while ([BitConverter]::ToUInt32($bytes, [int]$offset + 12) -ne 0) {
      $nameRva = [BitConverter]::ToUInt32($bytes, [int]$offset + 12)
      $names += Read-AsciiZ $bytes (Get-FileOffset $pe.Sections $nameRva)
      $offset += 20
    }
  }
  $delayRva = [BitConverter]::ToUInt32($bytes, $pe.Optional + 216)
  if ($delayRva -ne 0) {
    $offset = Get-FileOffset $pe.Sections $delayRva
    while ([BitConverter]::ToUInt32($bytes, [int]$offset + 4) -ne 0) {
      $nameRva = [BitConverter]::ToUInt32($bytes, [int]$offset + 4)
      $names += Read-AsciiZ $bytes (Get-FileOffset $pe.Sections $nameRva)
      $offset += 32
    }
  }
  $names
}

$app = $null
$failed = $false
$reported = $false

# The program must not need the Visual C++ Redistributable: that DLL set is not on a plain PC.
$exe = (Resolve-Path $Program).Path
$pe = Read-Pe $exe
$imports = @(Get-ImportedDlls $exe)
Write-Host "Imported DLLs: $($imports -join ', ')"
foreach ($dll in $imports) {
  if ($dll -match '^(vcruntime|msvcp|ucrtbase|api-ms-win-crt)') {
    Write-Host "The program needs $dll, which a plain PC may not have (Visual C++ Redistributable)"
    $failed = $true
  }
}
if ($Version -and $pe.Subsystem -ne 2) {
  Write-Host "The program subsystem is $($pe.Subsystem), not 2 (Windows GUI): a console window would show"
  $failed = $true
}

try {
  try {
    Set-DisplayResolution -Width 1920 -Height 1080 -Force -ErrorAction Stop
  } catch {
    Write-Warning "Could not set display resolution: $_"
  }

  $stdout = Join-Path $checkDir 'stdout.log'
  $stderr = Join-Path $checkDir 'stderr.log'
  if ($PanicAtStart) { $env:EVE_PANIC_AT_START = '1' }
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

  if ($PanicAtStart) {
    # A panic at start must leave the program waiting behind the failure box. The box is found by
    # the class of a message box and its title: a debug build also has a console window.
    Add-Type -Namespace StartCheck -Name Windows -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr FindWindow(string className, string title);
[DllImport("user32.dll")]
public static extern bool IsWindowVisible(IntPtr window);
[DllImport("user32.dll")]
public static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
'@
    $box = [StartCheck.Windows]::FindWindow('#32770', 'EVE Means of Profit')
    $owner = [uint32]0
    if ($box -ne [IntPtr]::Zero) {
      $null = [StartCheck.Windows]::GetWindowThreadProcessId($box, [ref]$owner)
    }
    if ($app.HasExited -or $owner -ne $app.Id -or -not [StartCheck.Windows]::IsWindowVisible($box)) {
      Write-Host 'No failure box of the app is on the screen'
      $failed = $true
    } else {
      Write-Host 'The failure box is on the screen'
    }
    $panicLogged = $false
    foreach ($log in @(Get-ChildItem -Path (Join-Path (Join-Path (Join-Path $env:APPDATA 'eve-means-of-profit') 'data') 'logs') -Filter 'start-*.log' -File -ErrorAction SilentlyContinue)) {
      Copy-Item -Path $log.FullName -Destination $checkDir -Force
      if (Select-String -Path $log.FullName -Pattern 'panic on purpose' -SimpleMatch -Quiet) {
        $panicLogged = $true
        if (-not (Select-String -Path $log.FullName -Pattern ' step creating the app' -SimpleMatch -Quiet)) {
          Write-Host "No 'step creating the app' line in the log of the panic"
          $failed = $true
        }
      }
    }
    if (-not $panicLogged) {
      Write-Host "No 'panic on purpose' line in the app log"
      $failed = $true
    }
    if (-not $screenshotOk) {
      Write-Host "Screenshot failed: $screenshotError"
      $failed = $true
    }
    Write-Host "Panic check done, output in $checkDir"
  } else {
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

      # The newest log is this start's: it must show how far the start got.
      $newest = $logs | Sort-Object Name | Select-Object -Last 1
      $lines = @(Get-Content -Path $newest.FullName)
      $steps = @(
        'checking the data folder for an update',
        'opening the logins',
        'starting the window and graphics',
        'creating the app',
        'drawing the first frame',
        'first frame drawn'
      )
      $next = 0
      foreach ($line in $lines) {
        if ($next -lt $steps.Count -and $line.Contains(" step $($steps[$next])")) { $next++ }
      }
      if ($next -lt $steps.Count) {
        Write-Host "No line for the start step '$($steps[$next])' after the steps before it"
        $failed = $true
      }
      if (@($lines | Where-Object { $_ -match '^\S+ \S+ graphics ' }).Count -eq 0) {
        Write-Host 'No graphics line in the app log'
        $failed = $true
      }
      if (@($lines | Where-Object { $_.Contains(' start Windows ') -and $_.Contains(' build ') }).Count -eq 0) {
        Write-Host 'No Windows version line in the app log'
        $failed = $true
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
  }
} finally {
  Remove-Item Env:\EVE_PANIC_AT_START -ErrorAction SilentlyContinue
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
