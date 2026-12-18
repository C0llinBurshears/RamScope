# RamScope

A Rust task manager for Windows. It shows **every** process, including the ones
Task Manager's normal tab hides (System, Registry, Memory Compression,
Secure System, Vmmem/WSL). A bar at the top shows where all your RAM went,
including memory that doesn't belong to any process: the kernel, drivers,
shared DLLs and hardware-reserved RAM.

## Build and run

Open **PowerShell**, then run:

```powershell
cd $HOME\Desktop\RamScope
cargo run --release
```

The finished program is saved at `Desktop\RamScope\target\release\ramscope.exe`.
You can pin it to the taskbar or make a shortcut to it.

## Tips

- **Hidden from Task Manager** filter: shows only the processes Task Manager hides.
- **Group by name**: adds up all copies, such as 80 × `svchost.exe`.
- Right-click a row to end it, open its file location or copy its path.
- **Restart as admin**: shows more file paths and lets you end more processes.
  Core Windows processes are blocked from being ended, because ending them would crash the PC.
- Hover over the bar, the column headers and names like *Memory Compression* for explanations.

## Is it safe to end?

The **Safe to end?** column rates every process. Hover the rating to see why.

- **Safe**: only that program closes. You'd lose any unsaved work in it.
- **Careful**: part of Windows or another program's background service. Something
  (sound, Wi-Fi, printing, the taskbar) may stop working until it restarts or you reboot.
- **Never**: a core part of Windows. Ending it crashes the PC, so RamScope blocks it.

## Optimize

Click **⚡ Optimize** in the top-right corner and pick a mode. RamScope shows you its plan
with checkboxes before it does anything. Nothing that's part of Windows is ever touched.

- **Gaming**: closes cloud sync, local AI servers (Ollama, LM Studio) and Docker/WSL,
  boosts your game to High priority and switches to the High performance power plan.
  Discord and Steam stay open.
- **Work**: closes game launchers and games and switches back to the Balanced power plan.
- **CAD (Fusion / Blender)**: closes games, launchers and RAM-heavy background apps,
  boosts Fusion / Blender and switches to High performance.

Browsers, editors and CAD apps are asked to close politely, so they can offer to save.
**Undo** puts the power plan and priorities back. Apps that were closed stay closed.

## Performance tab

Click **Performance** at the top for live 60-second graphs, like Task Manager's Performance tab:

- **CPU**: total and per-core usage, current speed, core count and up time.
- **Memory**: in use, available, committed and cached memory, plus kernel pools.
- **Disks**: active time, read and write speed, used and free space.
- **Wi-Fi**: download and upload speed, network name, signal strength, band and link rate.
- **Ethernet**: download and upload speed and link speed.
- **VPN / Virtual**: Tailscale and similar adapters, shown once they carry traffic.
- **GPU**: usage per engine (3D, Copy, Video Decode/Encode, Compute) and dedicated/shared video memory.

The Processes tab also has a **GPU** column, so you can see which program is using the GPU.

## Health log

The **Health log** tab records anything that tends to cause glitches while RamScope is running.
It also loads the last 3 days from Windows' own logs. It checks once a second, so it barely uses any CPU.
It can run minimized.

- **Display & GPU**: graphics driver crashes (TDR), GPU hangs and full video memory.
- **Sleep & screen**: screen turning off and on, PC sleep and wake, and unexpected restarts.
- **Mouse & USB**: mice and keyboards disconnecting and reconnecting, and USB errors.
- **Stutters & freezes**: driver latency spikes (DPC/interrupt time, a common cause of mouse skipping),
  whole-PC freezes, maxed-out CPU or disk.
- **Memory, Network, Hardware errors (WHEA), Disk and App crashes.**

**Press Ctrl+Alt+G the moment anything glitches**, even if the screen is scrambled. RamScope
saves what the PC was doing at that second and lines it up with everything else.

"What RamScope found" at the top of the tab turns the patterns into plain-English causes and fixes.
Events are also saved to `%LOCALAPPDATA%\RamScope\health-log.txt` (click **Open log file**).

## Cached memory

On Performance → Memory, click the **Cached** number to see what's in the cache and how big each part is.
You can clear it (needs admin), auto-clear it when free RAM runs low, or **Trim** a program's idle memory.
You can also right-click any process → **Trim RAM**.

## Ctrl+Shift+Esc

⚙ Options → **Ctrl+Shift+Esc opens RamScope**. Windows asks for admin once. This is the same official
"replace Task Manager" setting that Microsoft's Process Explorer uses. Untick it to get the normal Task Manager back.
Keep RamScope in this folder: if you move or delete it while this is on, Ctrl+Shift+Esc won't open anything until you turn it off.
Only one RamScope window ever opens. Pressing the shortcut again brings it to the front.

## Task Manager features

- **Columns**: right-click any column header to show or hide columns: Description (friendly name), Status
  (Suspended / Not responding), Disk, User, Publisher, Window title, Working set, Commit, Threads, Handles.
- **Right-click a process**: End task (closes it politely), End process, End process tree, Restart (Explorer),
  Suspend / Resume, Efficiency mode, Set priority, Set affinity, Trim RAM, Go to service(s), Open file location,
  Properties, Search online.
- **Startup apps** tab: turn apps that start when you sign in on or off, and see which are running now and how much RAM they use.
- **Services** tab: start, stop and restart services, and jump to the process that hosts each one.
- **▶ Run new task**, with an option to run as administrator.
- **⚙ Options**: Start with Windows (minimized), Always on top, which tab opens first, Open Resource Monitor.
