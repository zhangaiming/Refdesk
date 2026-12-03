$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
$draft = [Console]::In.ReadToEnd()
Add-Type -AssemblyName UIAutomationClient, System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class RefdeskChatFocus {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
}
'@
[void][RefdeskChatFocus]::SetThreadDpiAwarenessContext([IntPtr]::new(-4))
$hwnd = [IntPtr]::new([long]$env:REFDESK_CHAT_WINDOW)
if ([RefdeskChatFocus]::GetForegroundWindow() -ne $hwnd) { exit 1 }
$root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
if ((Get-Process -Id $root.Current.ProcessId).ProcessName -ne 'ChatGPT') { exit 1 }
$edits = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
$fields = @($root.FindAll([System.Windows.Automation.TreeScope]::Descendants,$edits) | Where-Object {
    $_.Current.IsEnabled -and !$_.Current.IsOffscreen -and ($_.Current.AutomationId -eq 'prompt-textarea' -or $_.Current.ClassName -match '(?:^|\s)ProseMirror(?:\s|$)')
})
if ($fields.Count -ne 1) { exit 1 }
$field = $fields[0]
function Test-ComposerElement($element) {
    $walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
    while ($null -ne $element) {
        if ([System.Windows.Automation.Automation]::Compare($field, $element)) { return $true }
        if ([System.Windows.Automation.Automation]::Compare($root, $element)) { break }
        $element = $walker.GetParent($element)
    }
    return $false
}
function Test-ComposerFocus {
    ([RefdeskChatFocus]::GetForegroundWindow() -eq $hwnd) -and
        (Test-ComposerElement ([System.Windows.Automation.AutomationElement]::FocusedElement))
}
function Wait-ComposerFocus {
    for ($i = 0; $i -lt 8; $i++) {
        if (Test-ComposerFocus) { return $true }
        Start-Sleep -Milliseconds 40
    }
    return $false
}
if (!(Test-ComposerFocus)) {
    try { $field.SetFocus() } catch [System.InvalidOperationException] { }
    if (!(Wait-ComposerFocus)) {
        # Chromium can keep keyboard focus on the transcript after SetFocus.
        $rect = $field.Current.BoundingRectangle
        $point = [System.Windows.Point]::new([Math]::Floor($rect.X + $rect.Width / 2), [Math]::Floor($rect.Y + $rect.Height / 2))
        if ([RefdeskChatFocus]::GetForegroundWindow() -ne $hwnd -or
            !(Test-ComposerElement ([System.Windows.Automation.AutomationElement]::FromPoint($point)))) { exit 1 }
        if (![RefdeskChatFocus]::SetCursorPos($point.X, $point.Y)) { exit 1 }
        $cursor = [System.Windows.Forms.Cursor]::Position
        if ($cursor.X -ne $point.X -or $cursor.Y -ne $point.Y -or
            [RefdeskChatFocus]::GetForegroundWindow() -ne $hwnd -or
            !(Test-ComposerElement ([System.Windows.Automation.AutomationElement]::FromPoint($point)))) { exit 1 }
        [RefdeskChatFocus]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
        [RefdeskChatFocus]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
        if (!(Wait-ComposerFocus)) { exit 1 }
    }
}
if (!(Test-ComposerFocus)) { exit 1 }
[System.Windows.Forms.Clipboard]::SetText($draft)
[System.Windows.Forms.SendKeys]::SendWait('^{END}')
if (!(Test-ComposerFocus)) { exit 1 }
[System.Windows.Forms.SendKeys]::SendWait('^v')
