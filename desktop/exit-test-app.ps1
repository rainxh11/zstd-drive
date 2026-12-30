# Only send shell callbacks to the disposable desktop started by the test.
if (!('TestTray' -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class TestTray {
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint process);
}
"@
}
function Exit-TestDesktop([Diagnostics.Process]$Process, [IntPtr]$Window = [IntPtr]::Zero) {
    if ($Process.HasExited) {return}
    for ($attempt=0; $Window -eq [IntPtr]::Zero -and $attempt -lt 20; $attempt++) {
        Start-Sleep -Milliseconds 100
        $Process.Refresh()
        $Window=$Process.MainWindowHandle
    }
    [uint32]$owner = 0
    $null = [TestTray]::GetWindowThreadProcessId($Window, [ref]$owner)
    if ($Window -eq [IntPtr]::Zero -or $owner -ne $Process.Id) {throw 'Unexpected test window owner'}
    # WM_APP + 67, WM_CONTEXTMENU. Find the tray menu by process, even when hidden.
    if (![TestTray]::PostMessage($Window, 32835, 0, 123)) {throw 'Could not request tray menu'}
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $Process.Id)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $retryAt = 1500
    while ($timer.Elapsed.TotalSeconds -lt 6) {
        Start-Sleep -Milliseconds 140
        $menuVisible = $false
        foreach ($candidate in $root.FindAll([System.Windows.Automation.TreeScope]::Children,$condition)) {
            if ($candidate.Current.Name -ne 'ZstdDrive menu') {continue}
            $menuVisible = $true
            $exit = $candidate.FindFirst([System.Windows.Automation.TreeScope]::Descendants,
                [System.Windows.Automation.PropertyCondition]::new(
                    [System.Windows.Automation.AutomationElement]::NameProperty,'Exit ZstdDrive'))
            if (!$exit) {continue}
            $exit.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
            if (!$Process.WaitForExit(8000)) {throw 'Tray exit failed'}
            return
        }
        # The menu dismisses on focus loss. Only reopen a dismissed menu.
        if (!$menuVisible -and $timer.ElapsedMilliseconds -ge $retryAt -and !$Process.HasExited) {
            $null = [TestTray]::GetWindowThreadProcessId($Window, [ref]$owner)
            if ($owner -ne $Process.Id) {throw 'Test window changed'}
            $null = [TestTray]::PostMessage($Window, 32835, 0, 123)
            $retryAt += 1500
        }
    }
    throw "No idle tray exit for isolated PID $($Process.Id)"
}
