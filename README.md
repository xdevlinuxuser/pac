![pac logo](logo.png)

# pac

One apt-like package command for every OS, written in Rust (zero external crates), plus a shell config setupper for aliases and completions.

```bash
sudo pac install firefox        # pacman -S / apt install / dnf install / brew install / winget install ...
pac update
sudo pac upgrade -y
pac search rust
pac autoremove
pac optional firefox            # inspect optional deps / Recommends before installing
pac why vim                     # what depends on a package
pac stats                       # counts, orphans and cache usage
pac doctor                      # environment health check
pac status                      # shows detected OS, backend and shell
```

`pac` detects the OS and available package manager, translates one vocabulary into native commands, and elevates with `sudo`/`doas` on Unix only when the backend needs root. So `sudo pac install foo` and `pac install foo` both work; `brew`/`nix`/`winget`/`scoop`/`choco` never auto-elevate.

## Supported systems

| OS / distro | Auto-detected backend |
| --- | --- |
| Arch, Manjaro, Endeavour, CachyOS, Garuda | `pacman` (plus `--aur` → `paru`/`yay`) |
| Debian, Ubuntu, Mint, Pop!_OS, Kali, Raspbian | `apt-get` / `apt` (`dpkg` for files/owns/check) |
| Fedora, RHEL, CentOS, Rocky, Alma, Nobara | `dnf` / `yum` (`rpm` for files/owns/check) |
| openSUSE, SLES | `zypper` (`rpm` for files/owns/check) |
| Alpine | `apk` |
| Void Linux | `xbps-install` / `xbps-remove` / `xbps-query` |
| NixOS / Nix | `nix` |
| Gentoo | `emerge` (`qlist`/`qfile`/`eclean-dist`) |
| Solus | `eopkg` |
| macOS / Linuxbrew | `brew` |
| Windows 10/11 | `winget`, `scoop`, `choco` |
| FreeBSD | `pkg` |
| Termux (Android) | `pkg` (apt wrapper, no root) |

Anything else: `pac --backend <bin>` infers the command style from the executable name, or passes arguments through verbatim for unknown tools. You can also pin a backend or OS family in config (`backend = "auto" | "arch" | "debian" | "fedora" | "macos" | "windows" | ...`).

## Install

### One-line installer (recommended)

```bash
curl -fsSL https://raw.githubusercontent.com/xdevlinuxuser/pac/main/install.sh | sh
```

This downloads a prebuilt binary for your OS/arch (Linux x86_64 today; otherwise builds from source with cargo), prints the release version it is installing, installs it to `/usr/local/bin` (when run as root) or `~/.local/bin`, and runs `pac setup` to add the `apt`/`apt-get` aliases and shell completion to your rc file. Reload your shell afterwards (`source ~/.bashrc`, `. ~/.zshrc`, `. ~/.config/fish/config.fish`, or `. $PROFILE`).

### Cross-platform (any OS with Cargo)

```bash
cargo install --path .
pac setup
```

Unix / Arch:

```bash
./install.sh          # builds release and installs to /usr/local/bin/pac (needs root)
pac setup
source ~/.bashrc
```

`/usr/local/bin` is in sudo's default `secure_path` on Arch, which is why `sudo pac install ...` works. If `pac` lives elsewhere, run `sudo pac setup --sudoers` on Linux to add its directory to sudo's `secure_path` via `/etc/sudoers.d/pac` (validated with `visudo -cf`).

Windows (PowerShell):

```powershell
.\install.ps1
# add %LOCALAPPDATA%\pac\bin to your PATH, then:
pac setup
. $PROFILE
```

## Command mapping

| `pac` command | pacman | apt | dnf | brew | winget |
| --- | --- | --- | --- | --- | --- |
| `install`, `add` | `-S` | `-y install` | `-y install` | `install` | `install --accept-*` |
| `remove`, `uninstall` | `-R` (`--purge`: `-n -s`) | `remove` / `purge` | `remove` | `uninstall` | `uninstall` |
| `update` | `-Sy` | `update` | `makecache` | `update` | `source update` |
| `upgrade` | `-Syu` | `upgrade` | `upgrade` | `upgrade` | `upgrade --all` |
| `search` | `-Ss` | `search` | `search` | `search` | `search` |
| `show` | `-Si` | `show` | `info` | `info` | `show` |
| `list` | `-Q` | `list --installed` | `list installed` | `list` | `list` |
| `autoremove` | `-Qtdq` + `-Rns` | `autoremove` | `autoremove` | `autoremove` | — |
| `clean` | `-Sc` / `-Scc` | `autoclean` / `clean` | `clean packages` / `clean all` | `cleanup` | — |
| `files` | `-Ql` | `dpkg -L` | `rpm -ql` | `list <pkg>` | — |
| `owns` | `-Qo` | `dpkg -S` | `rpm -qf` | — | — |
| `check` | `-Qkk` | `dpkg -V` | `rpm -V` | — | — |
| `count` | `-Q` | `dpkg-query -W` | `rpm -qa` | `list --formula` | `list` |
| `history [n]` | `/var/log/pacman.log` | `/var/log/apt/history.log` | `/var/log/dnf.log` | `PAC_LOG` | `PAC_LOG` |

Commands a backend cannot express fail with a clear message instead of running a wrong command.

## AUR, .deb packages and Flatpak

```bash
pac aur search firefox            # search AUR (+ Chaos-AUR if enabled/--chaotic)
pac aur install some-aur-pkg      # Chaos-AUR if available, else build with git+makepkg
pac chaotic enable                # add the Chaos-AUR repo
pac chaotic search firefox        # search Chaos-AUR
pac chaotic install some-pkg      # install straight from Chaos-AUR
pac --chaotic install some-pkg    # force Chaos-AUR for a normal install

pac install ./package.deb         # install a local .deb (dpkg + apt-get -f install)
pac install https://example.com/pkg.deb   # downloads, then installs the .deb

pac flatpak install org.mozilla.firefox   # Flathub (flatpak)
pac flatpak search firefox
pac flatpak list
pac flatpak update
```

- `pac --aur install <pkg>` prefers a helper (`paru`/`yay`) when present, otherwise builds natively.
- `pac install <pkg>` on pacman also falls back to the AUR when the package is not found in the repositories (Chaotic-AUR first when enabled); `--no-aur` disables that fallback.
- AUR installs prefer **Chaotic-AUR** when it's enabled (or with `--chaotic`), falling back to building from the AUR with `git`+`makepkg`; `pac aur search` and `pac chaotic search` cover both sources.
- `.deb` installs run `dpkg -i` followed by `apt-get install -f -y` to resolve dependencies; they print the full command and run through `sudo`/`doas` when not root.
- Flatpak apps are installed from the system `flatpak` CLI (Flathub is used by default for `flatpak install`).
- Downloads and long operations show an animated braille spinner/progress bar on stderr (curl/wget based; no TLS implementation needed).

## Archives, self-update, Chaos-AUR and menus

```bash
pac install ./app.rpm                 # rpm -Uvh or dnf install (auto-detected)
pac install ./app.deb                 # dpkg -i + apt-get -f install
pac install ./app.pkg.tar.zst         # pacman -U
pac install --menu firefox code discord   # interactive multi-select menu
pac chaotic enable                    # add Chaos-AUR repo + sync (Arch)
pac chaotic install some-chaotic-pkg  # ensure repo, then pacman -S
pac self-update                       # check GitHub Releases and update pac
pac update                            # also offers to update pac itself
```

- Archive installs show a spinner/progress and print the exact command; `.rpm` uses `dnf install` when available, otherwise `rpm -Uvh`; `.pkg.tar.*` uses `pacman -U`; `.deb` uses `dpkg -i` + dependency repair.
- `pac self-update` queries the GitHub API for the latest release, asks for confirmation, and replaces the running binary (backing up the old one to `pac.bak`).
- `pac update` checks for a newer `pac` first and offers to update it before refreshing packages.
- `pac install --menu` lists the requested packages with numbers so you can pick a subset before installing.
- `pac --chaotic install <pkg>` enables Chaos-AUR (adds `/etc/pacman.d/chaotic.conf`, syncs) and installs via pacman.
- When a package (e.g. firefox, code, discord) exists both natively and in Flatpak, `pac install` asks which one to use on a terminal.

## Optional dependencies (interactive)

Before installing, `pac` looks up the target's optional dependencies (pacman `Optional Deps`, apt `Recommends`/`Suggests`, dnf/zypper `Recommends`), filters out anything already installed, and asks which extras you want:

```text
$ pac install firefox
Optional dependencies:
  [1] firefox-i18n: Localizations
  [2] hunspell-dictionary: Spell checking
  [3] onnxruntime: Local machine learning features such as smart tab groups
Select numbers (e.g. 1 3, 2-4), 'a' for all, Enter to skip:
2
```

Selected packages are appended to the install command. Modes:

- `ask` (default) — prompt on a terminal; silently skip in scripts/pipelines
- `never` — ignore optional deps (`--no-optional`, or `-y`/`--yes` on an `ask` config)
- `all` — include every uninstalled optional dep (`--with-optional`)

Set the default with `pac config set optional_deps ask|never|all`, or override per command with `--optional <mode>`. `pac optional <pkg>` lists optional deps without installing anything. Discovery only runs for backends that expose this metadata (pacman, apt, dnf, zypper).

## Quality-of-life commands

- `pac history [n] --install --remove --upgrade --grep <text>` — filter the backend's log
- `pac optional <pkg>` — list optional deps / Recommends with `[installed]` markers
- `pac why <pkg>` — show installed packages that depend on `<pkg>`
- `pac stats` — installed/explicit/orphan counts, cache size and largest packages
- `pac doctor` — check config, backend, shell rc/completion, elevation and logs
- `pac status` — detected OS, backend, shell and optional-deps mode

Global options (before or after the subcommand):

- `-y`, `--yes`, `--noconfirm` → native non-interactive flag (`--noconfirm`, `-y`, `--silent`, ...); also skips the optional-deps prompt
- `-n`, `--dry-run` → print the translated command without executing it
- `-q`, `--quiet`, `-v`, `--verbose`
- `--aur` → AUR helper (`paru`/`yay`, Arch only)
- `--backend <bin>` → override the detected backend
- `--optional <ask|never|all>`, `--with-optional`, `--no-optional`
- `--shell <name>` → `bash`, `zsh`, `fish`, `powershell` (for `setup`/`completion`)
- `--needed`, `--purge`, `--installed`, `--explicit`, `--force`, `--all`
- Unrecognised flags are forwarded to the backend verbatim.

## Shell config setupper

`pac setup` detects your shell (`$SHELL`, fallback by OS: zsh on macOS, PowerShell on Windows, bash elsewhere) and writes a marked, idempotent block to the matching rc file:

| Shell | Default rc file | Completion file |
| --- | --- | --- |
| bash | `~/.bashrc` | `~/.config/pac/completion.bash` |
| zsh | `~/.zshrc` | `~/.config/pac/completion.zsh` |
| fish | `~/.config/fish/config.fish` | `~/.config/pac/completion.fish` |
| PowerShell | `Documents/PowerShell/Microsoft.PowerShell_profile.ps1` | `~/.config/pac/completion.ps1` |

Default aliases are `apt` and `apt-get` → `pac`. Everything outside the `# >>> pac setup >>>` / `# >>> pac setup end <<<` markers is untouched; `pac teardown` removes the block.

Options for `pac setup`:

- `--shell <name>` — override shell detection
- `--bashrc <path>` — custom rc file (also saved as the `bashrc` setting)
- `--sudo-wrap` — generate functions that call sudo automatically instead of aliases
- `--no-completion` — skip completion generation
- `--sudoers` — Linux only: add pac's directory to sudo's `secure_path`
- `-n`, `--dry-run` — preview

### Custom aliases

```bash
pac alias list
pac alias add p                # p = pac
pac alias add aur 'pac --aur'  # aur install foo
pac alias remove aur
```

### Configuration

`~/.config/pac/config.toml` (respects `XDG_CONFIG_HOME`; on Windows `%APPDATA%\pac\config.toml` if set, else `%USERPROFILE%\.config\pac\config.toml`):

```toml
backend = "auto"
aur_helper = "auto"
optional_deps = "ask"
sudo_wrap = false
shell = "zsh"

[aliases]
apt = "pac"
apt-get = "pac"
```

Manage with `pac config {show,path,get,set}`.

## Testing

```bash
cargo test
```

42 unit/integration tests use fake backend scripts and isolated `HOME`/`XDG_CONFIG_HOME`, covering cross-backend translations, elevation policy, optional-dependency discovery and interactive selection, shell setup for all four shells, completions, history filtering, stats, doctor, and command execution — no root or real package changes needed.

## Environment overrides

- `PAC_PACMAN_BIN` — override the backend binary (used by tests)
- `PAC_SUDO_BIN` — override the elevation command
- `PAC_NO_AUTO_SUDO=1` — disable automatic sudo/doas prefix
- `PAC_LOG` — log file used by `pac history`
