# windows-topbar: a top bar for Windows 10

[Русская версия](README.ru.md)

A status bar for the top of your Windows 10 screen, in the spirit of Waybar: virtual desktop indicator, system monitor, weather and clock in one line.

See your virtual desktops, CPU load, temperature and battery without opening anything. The bar sits at the top of the screen, keeps its own space so windows don't slide under it, and takes the look of your taskbar.

- Also in the bar: weather, clock, RAM, GPU load, and an icon while an app uses the microphone, camera or location.
- Arrange the modules with the mouse or turn off the ones you don't need.
- One exe of about 2 MB: no installer, no admin rights, about 9 MB of memory.

**[Download topbar.exe](https://github.com/Roman-breaks-everything/windows-topbar/releases/latest)** · Windows 10, 64-bit, not tested on Windows 11 · free, open source · English and Russian

![windows-topbar at the top of a Windows 10 screen: virtual desktops, weather, clock, CPU, temperature, RAM, GPU and battery](docs/screenshot-bar.png)

![Close-up of the system monitor: MEGA sync, Bluetooth, CPU load, temperature, RAM, page file, two GPUs and battery](docs/screenshot-modules.png)

Left to right: MEGA sync, Bluetooth, CPU load, temperature, RAM, page file, integrated GPU, discrete GPU, battery.

In the spirit of Linux panels such as Waybar and KDE Plasma. Written in Rust on top of Win32, no
frameworks: one exe of about 2 MB, about 9 MB of memory, about 0.2% of one CPU core.

## Features

- **Virtual desktop indicator.** One dot per desktop: a capsule for the current one, a filled dot
  for a desktop with windows, a ring for an empty one. Click a dot to switch to that desktop,
  click the current one to open Task View (same as Win+Tab).
- **Clock.** Click it to open the Windows calendar right below.
- **Weather** from open-meteo.com, no API key, with an icon for the conditions. Right-click it for
  "Weather settings…": a city with suggestions as you type, °C or °F, and the forecast site to open on click
  (weather.com, AccuWeather, Windy, yr.no, Yandex Weather).
- **System monitor:** CPU load, temperature, RAM, page file (how much is used; hidden when the page
  file is off), integrated and discrete GPU load (a sleeping discrete GPU is not woken up), power
  draw in watts, battery level and time left.
- **Privacy indicator.** An icon while an app is using the microphone, camera or location. Click it
  to see which apps used them recently.
- **Bluetooth.** An icon while at least one device is connected.
- **MEGA.** MEGAcmd sync progress (direction and percentage), see [MEGA module](#mega-module).
- **Hot corners.** Push the pointer into a screen corner to open Task View or run your own command.
- **Multiple monitors.** The bar on the main monitor only, a copy on each, one bar across all
  screens, or an empty strip that only reserves the space.
- **Looks like the taskbar:** transparency and blur, the Windows interface font,
  [Lucide](https://lucide.dev) icons.

![The bar changes color together with the taskbar when the Windows theme and accent color change](docs/topbar-theme.gif)

## Installation

1. Download `topbar.exe` from the latest release:
   [releases/latest](https://github.com/Roman-breaks-everything/windows-topbar/releases/latest).
2. Put it into any folder, for example `%LOCALAPPDATA%\Programs\topbar`, and run it.
   There is no installer and no administrator rights are needed.

Requirements: Windows 10, 64-bit. The bar has not been tested on Windows 11.

To start the bar with Windows, put a shortcut to `topbar.exe` into the Startup folder
(`Win+R` → `shell:startup`).

The file is not signed, so on first run Windows may show the warning "Windows protected your PC".
Click "More info" → "Run anyway".

## Build

You need Rust with the `stable-x86_64-pc-windows-gnu` toolchain (via rustup).

```powershell
.\build.ps1
```

After the build, `build.ps1` closes the running bar, copies `topbar.exe` to the project root and starts
it. The working file is `topbar.exe` in the root; the `target` folder is only needed for building
(`cargo clean` removes it). To start the bar with Windows, put a shortcut to `topbar.exe` into the
Startup folder (`Win+R` → `shell:startup`).

## Configuration

On first run the bar creates its config files in `%APPDATA%\topbar`:

- `config.toml`: appearance, spacing, which modules go into which zone (`[zones]`: left, center,
  right), hot corners, monitor mode;
- `modules\<name>.toml`: settings of one module, such as text format, icon, interval and click action.

Every setting is explained in a comment in the file. Save a file and the bar rebuilds itself.

Right-click an empty spot on the bar for the menu: arrange modules with the mouse, turn modules off,
hot corners, monitor mode. Right-click a module for its own menu.

For two modules of the same type, such as two GPUs, create two files with different names and the
same `type`.

## MEGA module

Shows the sync state of [MEGAcmd](https://mega.io/cmd) running in WSL. The bar starts a small loop in
WSL that writes the state to a file every few seconds, and the bar only reads that file.

The scripts are in the `wsl/` folder. Put them into `~/.local/bin` in WSL and make them executable:

```sh
mkdir -p ~/.local/bin
cp wsl/topbar-mega-status.sh wsl/topbar-mega-info.sh ~/.local/bin/
chmod +x ~/.local/bin/topbar-mega-status.sh ~/.local/bin/topbar-mega-info.sh
```

- `topbar-mega-status.sh`: the loop that writes the state for the bar;
- `topbar-mega-info.sh`: a window with the list of syncs and transfers, opened by clicking the module.

## Debug counter

With the environment variable `TOPBAR_STATS=1` the bar writes to `%LOCALAPPDATA%\topbar\stats.log`
once a minute: how many times it woke up, which messages it received, and how long polling the modules
and drawing took. Without the variable it counts nothing.

## License

GPL-3.0-or-later, see [`LICENSE`](LICENSE). The Lucide icon font is under the ISC license
(`assets/LUCIDE-LICENSE.txt`).
