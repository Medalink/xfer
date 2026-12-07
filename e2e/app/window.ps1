# Acts on the top-level window of a process, on the desktop this script runs on (start it with hidden-desktop.ps1 -Desktop
# to reach the app's hidden desktop).
#
#   pwsh -NoProfile -File e2e/app/window.ps1 -ProcessId <pid> -Action close|state -ResultFile <file>
#
# close posts WM_CLOSE to the window, as the window's close button does. Both actions write `visible` or `hidden`, or
# `none` when the process has no window, to -ResultFile once the window had a moment to react.
param(
    [Parameter(Mandatory)][int] $ProcessId,
    [Parameter(Mandatory)][ValidateSet('close', 'state')][string] $Action,
    [Parameter(Mandatory)][string] $ResultFile
)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class Windows
{
    delegate bool EnumWindowsProc(IntPtr window, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowsProc callback, IntPtr parameter);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr window, StringBuilder text, int count);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);

    public static IntPtr Find(uint process)
    {
        IntPtr found = IntPtr.Zero;
        EnumWindows((window, parameter) =>
        {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            var title = new StringBuilder(256);
            GetWindowTextW(window, title, 256);
            if (owner == process && title.ToString() == "xfer") { found = window; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void Close(IntPtr window) { PostMessageW(window, 0x0010, IntPtr.Zero, IntPtr.Zero); }
    public static bool Visible(IntPtr window) { return IsWindowVisible(window); }
}
'@

$window = [Windows]::Find([uint32] $ProcessId)
if ($window -eq [IntPtr]::Zero) { Set-Content -Path $ResultFile -Value 'none'; exit 0 }
if ($Action -eq 'close') { [Windows]::Close($window); Start-Sleep -Milliseconds 1000 }
Set-Content -Path $ResultFile -Value ($(if ([Windows]::Visible($window)) { 'visible' } else { 'hidden' }))
