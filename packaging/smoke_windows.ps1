# Test the finished Windows package: rip a mounted disc, then install, run and uninstall.
# Run build_windows.sh first. Usage: pwsh -File packaging/smoke_windows.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$app = "$root\target\dist\DiscMaster"
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'DiscMaster.lnk'
$installed = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6E0B4B0C-6C0F-4B7E-9D0E-6B1D3B1C52A7}_is1'

# The test uninstalls DiscMaster at the end, which would remove a real installation.
if ((Test-Path $installed) -or (Test-Path $shortcut)) {
    Write-Host 'DiscMaster is installed on this PC; not touching it.'
    exit 1
}

function Check($what, $ok) {
    if (-not $ok) { throw "FAILED: $what" }
    Write-Host "ok: $what"
}

$env:PATH = "$env:SystemRoot\System32" # only the bundled tools may be found
$tmp = Join-Path ([IO.Path]::GetTempPath()) "dm-smoke-$PID"
$out = "$tmp\शादी"
$dir = "$tmp\Disc Master"
# Discs can hold data after the end of their file system, which must be copied too.
$iso = "$tmp\vcd.iso"
New-Item -ItemType Directory $tmp | Out-Null
Copy-Item "$root\tests\fixtures\vcd.iso" $iso
Add-Content $iso -AsByteStream -Value ([byte[]](, 0xAB * 204800))
try {
    Mount-DiskImage $iso | Out-Null
    $drives = & "$app\discmaster.exe" --json drives | Out-String | ConvertFrom-Json
    $drive = $drives | Where-Object label -EQ 'SMOKE_VCD'
    Check 'the mounted disc is listed' $drive

    & "$app\discmaster.exe" rip $drive.device -o $out
    Check 'the disc is ripped' ($LASTEXITCODE -eq 0 -and (Test-Path "$out\VCD_Track_01.mp4"))

    # Saved as an ISO, the mounted disc must come back byte for byte.
    & "$app\discmaster.exe" rip $drive.device --type data -o "$out\iso"
    $copy = Get-ChildItem "$out\iso\*.iso" | Select-Object -First 1
    Check 'the disc is saved as an ISO' ($LASTEXITCODE -eq 0 -and $copy)
    Check 'the ISO is identical to the disc' ((Get-FileHash $copy.FullName).Hash -eq (Get-FileHash $iso).Hash)

    $setup = Start-Process "$root\target\dist\DiscMaster-windows-x64-setup.exe" -Wait -PassThru `
        -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$dir`""
    Check 'setup succeeds' ($setup.ExitCode -eq 0)
    $missing = Get-ChildItem $app -Recurse -File -Name | Where-Object { -not (Test-Path "$dir\$_") }
    Check "every file is installed (missing: $missing)" (-not $missing)
    Check 'the install log is complete' (Select-String 'Installation process succeeded' "$dir\install.log" -Quiet)
    Check 'the Start menu shortcut exists' (Test-Path $shortcut)
    & "$dir\discmaster.exe" --version
    Check 'the installed program starts' ($LASTEXITCODE -eq 0)

    Start-Process "$dir\unins000.exe" -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES'
    # The uninstaller finishes in a second process.
    for ($i = 0; $i -lt 15 -and (Test-Path $dir); $i++) { Start-Sleep 1 }
    Check 'uninstalling removes everything' (-not (Test-Path $dir) -and -not (Test-Path $shortcut) -and -not (Test-Path $installed))
} finally {
    Dismount-DiskImage $iso | Out-Null
    if (Test-Path "$dir\unins000.exe") {
        Start-Process "$dir\unins000.exe" -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES'
    }
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
