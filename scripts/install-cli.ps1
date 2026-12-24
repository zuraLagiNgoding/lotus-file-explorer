<#
.SYNOPSIS
Adds a Lotus build or install folder to the current user's PATH, or removes it.

.PARAMETER Directory
Folder containing lotus.exe and lotus-gui.exe. Defaults to ..\target\release.

.PARAMETER Remove
Removes the folder from the current user's PATH instead of adding it.

.EXAMPLE
cargo build --release
.\scripts\install-cli.ps1

.EXAMPLE
.\scripts\install-cli.ps1 -Directory "$env:LOCALAPPDATA\Programs\Lotus"
#>
param(
    [string]$Directory = (Join-Path $PSScriptRoot '..\target\release'),
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'

$targetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Directory)
$targetDir = [System.IO.Path]::GetFullPath($targetDir).TrimEnd('\', '/')
if ([string]::IsNullOrWhiteSpace($targetDir) -or $targetDir.Length -le 2) {
    throw "Refusing to modify PATH for an invalid directory: '$Directory'."
}

function Normalize-PathEntry([string]$Entry) {
    $value = $Entry.Trim()
    if ($value.Length -gt 3) {
        $value = $value.TrimEnd('\', '/')
    }
    return $value.ToLowerInvariant()
}

function Send-EnvironmentBroadcast {
    if (-not ('LotusEnvironmentBroadcast' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class LotusEnvironmentBroadcast
{
    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern IntPtr SendMessageTimeoutW(
        IntPtr hWnd, uint msg, UIntPtr wParam, string lParam,
        uint flags, uint timeout, out UIntPtr result);

    public static void Broadcast()
    {
        UIntPtr result;
        SendMessageTimeoutW(new IntPtr(0xffff), 0x001A, UIntPtr.Zero, "Environment", 0x0002, 5000, out result);
    }
}
'@
    }
    [LotusEnvironmentBroadcast]::Broadcast() | Out-Null
}

$current = [Environment]::GetEnvironmentVariable('Path', [EnvironmentVariableTarget]::User)
$normalizedTarget = Normalize-PathEntry $targetDir
$entries = if ([string]::IsNullOrEmpty($current)) { @() } else { @($current -split ';') }
$alreadyPresent = @($entries | Where-Object { $_ -and ((Normalize-PathEntry $_) -eq $normalizedTarget) }).Count -gt 0

if ($Remove) {
    if (-not $alreadyPresent) {
        Write-Host "'$targetDir' is not in the user PATH."
        exit 0
    }
    $kept = @($entries | Where-Object { $_ -and ((Normalize-PathEntry $_) -ne $normalizedTarget) })
    [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), [EnvironmentVariableTarget]::User)
    Send-EnvironmentBroadcast
    Write-Host "Removed '$targetDir' from the user PATH. Open a new terminal for the change to take effect."
    exit 0
}

foreach ($name in @('lotus.exe', 'lotus-gui.exe')) {
    $exe = Join-Path $targetDir $name
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Missing '$exe'. Run 'cargo build --release' first, or pass -Directory pointing at an installed Lotus folder."
    }
}

if ($alreadyPresent) {
    Write-Host "'$targetDir' is already in the user PATH."
    exit 0
}

$newPath = if ([string]::IsNullOrWhiteSpace($current)) {
    $targetDir
} else {
    $current.TrimEnd(';') + ';' + $targetDir
}
[Environment]::SetEnvironmentVariable('Path', $newPath, [EnvironmentVariableTarget]::User)
Send-EnvironmentBroadcast
Write-Host "Added '$targetDir' to the user PATH. Open a new terminal and run 'lotus --help'."
