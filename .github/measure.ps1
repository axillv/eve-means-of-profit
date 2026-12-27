# Measures the test programs with the temporary folder on different disks.
$ErrorActionPreference = 'Continue'
function Line($t) { Write-Output "MEASURE $t" }

Get-PSDrive -PSProvider FileSystem | Format-Table Name, Used, Free | Out-String | Write-Output
Get-PhysicalDisk | Format-Table FriendlyName, MediaType, BusType, Size | Out-String | Write-Output
Line "cores=$env:NUMBER_OF_PROCESSORS temp=$env:TEMP workspace=$env:GITHUB_WORKSPACE runner_temp=$env:RUNNER_TEMP"
try { $s = Get-MpComputerStatus; Line "defender realtime=$($s.RealTimeProtectionEnabled) antivirus=$($s.AntivirusEnabled)" } catch { Line "defender status unreadable: $_" }

$w = [Diagnostics.Stopwatch]::StartNew()
cargo test --workspace --locked --no-run --message-format=json 2>build.err > build.json
Line "compile tests seconds=$([int]$w.Elapsed.TotalSeconds) exit=$LASTEXITCODE"
$programs = Get-Content build.json | ForEach-Object { $_ | ConvertFrom-Json } |
  Where-Object { $_.reason -eq 'compiler-artifact' -and $_.executable -and $_.profile.test }
$slow = $programs | Where-Object {
  ($_.manifest_path -match 'crates.(app|store).Cargo.toml$') -and ($_.target.kind -notcontains 'bin') }
Line "programs=$(@($programs).Count) slow=$(@($slow).Count)"

New-Item -ItemType Directory -Force measure | Out-Null
function Run($name, $temp, $threads) {
  New-Item -ItemType Directory -Force $temp | Out-Null
  $env:TEMP = $temp; $env:TMP = $temp
  $env:RUSTC_BOOTSTRAP = '1'
  foreach ($p in $slow) {
    $dir = Split-Path $p.manifest_path
    $label = "$(Split-Path $dir -Leaf)-$($p.target.kind[0])"
    $env:CARGO_MANIFEST_DIR = $dir
    Push-Location $dir
    $log = "$env:GITHUB_WORKSPACE/measure/$name-$label.txt"
    $w = [Diagnostics.Stopwatch]::StartNew()
    & $p.executable -Z unstable-options --report-time --test-threads $threads *> $log
    $code = $LASTEXITCODE
    Pop-Location
    $result = (Select-String -Path $log -Pattern '^test result' | Select-Object -Last 1).Line
    Line "run=$name program=$label threads=$threads seconds=$([int]$w.Elapsed.TotalSeconds) exit=$code $result"
  }
  Remove-Item Env:RUSTC_BOOTSTRAP, Env:CARGO_MANIFEST_DIR
}

$usual = $env:TEMP
Run 'usual' $usual 4
if (Test-Path D:\) { Run 'd-drive' 'D:\mt' 4 }

# A Dev Drive: a volume of its own that the virus scanner treats lightly.
$vhd = if (Test-Path D:\) { 'D:\dev.vhdx' } else { 'C:\dev.vhdx' }
"create vdisk file=$vhd maximum=20480 type=expandable`nattach vdisk`ncreate partition primary`nassign letter=V" | Set-Content dp.txt
diskpart /s dp.txt
Format-Volume -DriveLetter V -DevDrive -Confirm:$false -Force | Out-String | Write-Output
if (Test-Path V:\) { Run 'dev-drive' 'V:\mt' 4 } else { Line 'no dev drive' }

$best = if (Test-Path D:\) { 'D:\mt' } elseif (Test-Path V:\) { 'V:\mt' } else { $usual }
Run 'more-threads' $best 12

# The slowest tests of the first and the second run.
foreach ($f in Get-ChildItem measure -Filter *.txt) {
  Write-Output "SLOWEST $($f.Name)"
  Select-String -Path $f -Pattern '^test (.+) \.\.\. (\w+) <([\d.]+)s>' | ForEach-Object {
    $m = $_.Matches[0]; [pscustomobject]@{ s = [double]$m.Groups[3].Value; t = $m.Groups[1].Value; r = $m.Groups[2].Value } } |
    Sort-Object s -Descending | Select-Object -First 12 | ForEach-Object { Write-Output "  $($_.s) $($_.r) $($_.t)" }
}
exit 0
