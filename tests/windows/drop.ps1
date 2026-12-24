# Drops a file, then a folder, from a drag source onto the mozvox window with a real OLE drag
# (the way Explorer does it) and checks that mozvox starts playing it, which puts the track in the
# window title. Needs an interactive desktop: it moves the real mouse.
#
#   powershell tests/windows/drop.ps1 -Exe target\release\mozvox.exe -Out drop-out
param(
    [Parameter(Mandatory)] [string] $Exe,
    [string] $Out = "drop-out"
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$Out = New-Item -ItemType Directory -Force $Out | Select-Object -ExpandProperty FullName
$Exe = (Resolve-Path $Exe).Path

Add-Type -ReferencedAssemblies System, System.Windows.Forms, System.Drawing -TypeDefinition @"
using System;
using System.Collections.Specialized;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;

public class Dragger {
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out RECT r);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr hwnd);
    [StructLayout(LayoutKind.Sequential)] struct RECT { public int Left, Top, Right, Bottom; }
    const uint LEFTDOWN = 2, LEFTUP = 4;

    // Drags `path` from a small window to the middle of `target`; returns what the target
    // answered to the drop: Copy, Move, Link, or None when it refused or was never reached.
    public static string Drag(string path, IntPtr target) {
        RECT r;
        GetWindowRect(target, out r);
        Point to = new Point((r.Left + r.Right) / 2, (r.Top + r.Bottom) / 2);
        Form src = new Form();
        src.FormBorderStyle = FormBorderStyle.None;
        src.StartPosition = FormStartPosition.Manual;
        src.Bounds = new Rectangle(0, 0, 80, 80);
        src.TopMost = true;
        Point from = new Point(40, 40);
        string effect = "NoDragStarted";
        // DoDragDrop runs its own modal loop, which dispatches no WinForms timers: the mouse is
        // driven from threads.
        bool dragging = false, finished = false;
        src.MouseDown += (s, e) => {
            Console.WriteLine("drag: mouse down seen, starting the drag");
            StringCollection files = new StringCollection();
            files.Add(path);
            DataObject data = new DataObject();
            data.SetFileDropList(files);
            dragging = true;
            effect = src.DoDragDrop(data, DragDropEffects.Copy | DragDropEffects.Move | DragDropEffects.Link).ToString();
            finished = true;
            Console.WriteLine("drag: DoDragDrop returned " + effect);
            src.Close();
        };
        Thread mover = new Thread(() => {
            Thread.Sleep(300);
            SetCursorPos(from.X, from.Y);
            mouse_event(LEFTDOWN, 0, 0, 0, UIntPtr.Zero);
            for (int i = 0; i < 100 && !dragging; i++) Thread.Sleep(50);
            Thread.Sleep(300);
            const int steps = 30;
            for (int i = 1; i <= steps; i++) {
                SetCursorPos(from.X + (to.X - from.X) * i / steps, from.Y + (to.Y - from.Y) * i / steps);
                Thread.Sleep(40);
            }
            Thread.Sleep(600);
            Console.WriteLine("drag: releasing the button over the target");
            mouse_event(LEFTUP, 0, 0, 0, UIntPtr.Zero);
        });
        mover.IsBackground = true;
        // Whatever goes wrong, the case ends: release the button, cancel the drag, close the window.
        Thread watchdog = new Thread(() => {
            Thread.Sleep(20000);
            if (finished) return;
            Console.WriteLine("drag: watchdog fired");
            mouse_event(LEFTUP, 0, 0, 0, UIntPtr.Zero);
            keybd_event(0x1B, 0, 0, UIntPtr.Zero);
            keybd_event(0x1B, 0, 2, UIntPtr.Zero);
            try { src.BeginInvoke((Action)(() => src.Close())); } catch (Exception) { }
            Thread.Sleep(5000);
            if (finished) return;
            Console.WriteLine("drag: still stuck, giving up");
            Environment.Exit(3);
        });
        watchdog.IsBackground = true;
        src.Shown += (s, e) => {
            Console.WriteLine("drag: source window shown, target " + to.X + "," + to.Y);
            src.Activate();
            mover.Start();
            watchdog.Start();
        };
        Application.Run(src);
        return effect;
    }
}
"@

function Save-Screen($name) {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $bmp.Save((Join-Path $Out "$name.png"))
}

# A 30 second tone, so that the track is still playing when the title is read.
$media = New-Item -ItemType Directory -Force (Join-Path $Out "media")
$wav = Join-Path $media "tone.wav"
$rate = 8000; $n = $rate * 30
$ms = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter $ms
$w.Write([Text.Encoding]::ASCII.GetBytes("RIFF")); $w.Write([int](36 + $n * 2))
$w.Write([Text.Encoding]::ASCII.GetBytes("WAVEfmt ")); $w.Write([int]16)
$w.Write([int16]1); $w.Write([int16]1); $w.Write([int]$rate); $w.Write([int]($rate * 2))
$w.Write([int16]2); $w.Write([int16]16)
$w.Write([Text.Encoding]::ASCII.GetBytes("data")); $w.Write([int]($n * 2))
for ($i = 0; $i -lt $n; $i++) { $w.Write([int16](8000 * [Math]::Sin(2 * [Math]::PI * 440 * $i / $rate))) }
$w.Flush()
[IO.File]::WriteAllBytes($wav, $ms.ToArray())
$folder = New-Item -ItemType Directory -Force (Join-Path $Out "folder")
Copy-Item $wav (Join-Path $folder "folder-tone.wav") -Force

$failed = $false
foreach ($case in @(@("file", $wav), @("folder", $folder.FullName))) {
    $name, $path = $case
    # A fresh, empty profile for every run, so that nothing is restored and nothing is shared.
    $profile = New-Item -ItemType Directory -Force (Join-Path $Out "profile-$name")
    $env:APPDATA = Join-Path $profile "roaming"
    $env:LOCALAPPDATA = Join-Path $profile "local"
    $env:MOZVOX_AUDIO = "null"
    $log = Join-Path $Out "$name.log"
    $app = Start-Process $Exe -PassThru -RedirectStandardOutput $log -RedirectStandardError "$log.err"
    try {
        $deadline = (Get-Date).AddSeconds(30)
        while (-not $app.MainWindowHandle -or $app.MainWindowHandle -eq 0) {
            if ($app.HasExited) { throw "mozvox exited with code $($app.ExitCode) before showing a window" }
            if ((Get-Date) -gt $deadline) { throw "mozvox showed no window" }
            Start-Sleep -Milliseconds 300
            $app.Refresh()
        }
        # The first window of the process can be a transient one: wait for the real one.
        while ($app.MainWindowTitle -ne "mozvox") {
            if ((Get-Date) -gt $deadline) { throw "mozvox showed no window titled 'mozvox' (title '$($app.MainWindowTitle)')" }
            Start-Sleep -Milliseconds 300
            $app.Refresh()
        }
        Start-Sleep -Seconds 3
        $app.Refresh()
        $hwnd = $app.MainWindowHandle
        $before = $app.MainWindowTitle
        $effect = [Dragger]::Drag($path, $hwnd)
        $title = $before
        $deadline = (Get-Date).AddSeconds(10)
        while ($title -eq $before -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 300
            $app.Refresh()
            $title = $app.MainWindowTitle
        }
        Save-Screen "after-$name"
        $ok = $title -ne $before -and $title -like "*| mozvox"
        Write-Host "${name}: drop effect=$effect, title '$before' -> '$title': $(if ($ok) { 'OK' } else { 'FAILED' })"
        if (-not $ok) { $failed = $true }
    } catch {
        Write-Host "${name}: $_"
        Save-Screen "error-$name"
        $failed = $true
    } finally {
        foreach ($f in @($log, "$log.err", (Join-Path $profile "local\mozvox\crash.log"))) {
            if (Test-Path $f) { Write-Host "--- $f"; Get-Content $f -Tail 40 }
        }
        Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
    }
}
if ($failed) { exit 1 }
