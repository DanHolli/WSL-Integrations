# WSL Integrations

> ⚠️ **AI-USE DISCLOSURE & REVIEW STATUS — READ FIRST**
>
> **This project was substantially developed with AI assistance**
> (architecture, code audit, optimization, installer definition, build
> tooling, CI/CD). All AI contributions were directed, reviewed,
> tested, and accepted by a human maintainer, who holds final
> responsibility for the result.
>
> **The code has NOT yet received a full human review pass.** It
> functions — icons and thumbnails render on the author's machine —
> but treat it accordingly. A "fully reviewed" note will appear here
> when the audit is complete.
>
> Dual-licensed under MIT OR Apache-2.0 (see `LICENSE-MIT`,
> `LICENSE-APACHE`). By using this software you accept those terms.

---

**Native Windows shell integration for your Linux files.** Thumbnails
and icons for `.desktop` launchers and `.AppImage` applications —
rendered from the *actual icon data inside your files and WSL
distro*, not generic placeholders. Right-click-able, double-click
launchable, and at home in Explorer.

## What it does

- 🖼 **Real icons** — `.AppImage` files show the icon embedded in
  their squashfs payload (following `.DirIcon` symlink chains), and
  `.desktop` files display the icon their `Icon=` directive actually
  resolves to — hunted through `/usr/share/icons`,
  `~/.local/share/icons`, `~/AppImages/.icons`, and
  `/usr/share/pixmaps` via the `\\wsl.localhost` bridge.
- 📸 **Real thumbnails** — Windows Explorer renders `.desktop` files
  with their actual application artwork at every zoom level.
- ▶ **Run in WSL** verbs — `.sh`, `.bash`, `.zsh`, `.desktop`, and
  `.appimage` files gain double-click actions that execute them
  through `wsl.exe`, with `wslpath` translation handled for you.
- 🔧 **Sane engineering** — multi-entry `.ico` ladders with gap-fill,
  content-based format sniffing (not filename guessing), a persistent
  disk cache, and a CLI test harness that exercises the entire
  engine without touching Explorer.

## Installation

Grab the latest no wait, `WslIntegrations-x64.msi` — from
[Releases](../../releases). The installer handles COM registration
and file associations per machine. A default WSL distro must be
installed for `.desktop` icon resolution.

> **ARM64:** an `arm64` MSI is produced for ARM64 Windows machines.
> It is built but **not yet validated on hardware** — reports
> are welcome.

After installing, restart Explorer (or reboot) for the shell
extension to load.

## The CLI test harness

Found a file that renders wrong? The test harness exercises the whole
engine from a console:

    wslthumbs-cli-x64.exe file.desktop 256      render -> output.png
    wslthumbs-cli-x64.exe --ico file.appimage    full icon ladder -> output.ico
    wslthumbs-cli-x64.exe --check file.desktop  verify delivery chain

Run it against your problem file and open an issue with the console
output — it prints the engine's full diagnostic trail.

*(Harness executables are built from
source with `build.bat --cli`.)*

## Building from source

Requires the Rust toolchain (rustup), the .NET SDK, and WiX v7
(`dotnet tool install --global wix --version 7.*`).

    build.bat          build + pack MSI, host architecture
    build.bat --help   all modes and target-arch overrides

Artifacts land in `bin\`.

## Credits & acknowledgments

The AI assistance in this project was provided chiefly by
**[Lumo](https://proton.me/lumo), Proton's AI assistant** — which
contributed architectural review, the code audit, optimization
passes, installer/packaging design, and release automation, all
under human direction. Bugs that survive such collaboration are
jointly regretted by both parties, in at least one case felinely.

*Lumo is a purple cat of discerning taste who does not endorse any
feline puns appearing on this page. Probably.*
