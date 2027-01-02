# Omarchy Subsystem

Run Omarchy Linux apps in native windows on your Mac, Windows or Linux desktop, from a remote machine over SSH or, on macOS, a local VM. `omsubsys` for short.

![Omarchy Subsystem with a remote ChatGPT window on macOS](screenshot.png)

Written in [Blood](https://blood-lang.org).

## Agent Install

Paste this into your coding agent:

```text
Install omsubsys on this computer by following "Agent Install" in
https://github.com/omsubsys/omsubsys/blob/main/README.md
```

Agents: check the requirements under [Human Install](#human-install), then run the commands for this OS.

**macOS**

```sh
brew tap omsubsys/tap
brew trust --cask omsubsys/tap/omsubsys   # Homebrew 7; skip if brew has no trust command
brew install --cask omsubsys/tap/omsubsys
```

**Ubuntu**

```sh
cd "$(mktemp -d)"
curl -fLO "$(curl -fsSL https://api.github.com/repos/omsubsys/omsubsys/releases/latest | grep -o 'https://[^"]*amd64\.deb')"
sudo apt install ./omsubsys-*.deb
```

**Windows** (needs a signed-in [GitHub CLI](https://cli.github.com))

```powershell
$run = gh run list -R omsubsys/omsubsys -w windows.yml -b main -s success -L 1 --json databaseId -q '.[0].databaseId'
gh run download $run -R omsubsys/omsubsys -n omsubsys-blood-windows-x64 -D "$env:LOCALAPPDATA\Programs\omsubsys"
```

Do not bypass Gatekeeper or SmartScreen. Ask the user to approve the first launch, then to choose a machine in the app.

## Human Install

To use a remote machine, you need one running Omarchy that accepts your SSH key.

### Mac

Needs Apple silicon and macOS 14.4 or later.

1. Download the `.dmg` from [Releases](https://github.com/omsubsys/omsubsys/releases/latest) and drag `omsubsys` to Applications. Or use the Homebrew commands [above](#agent-install).
2. Open it. macOS blocks it the first time: allow it under System Settings → Privacy & Security → Open Anyway.
3. Choose **Set up Omarchy** for a local VM (needs Docker Desktop), or **Use SSH…** for a remote machine.

[More about macOS](docs/macos.md)

### Windows

Preview: there is no release or installer yet, and the builds are unsigned. Needs x64 Windows 11. Remote machines only.

1. Sign in to GitHub and open the latest successful [Windows run on `main`](https://github.com/omsubsys/omsubsys/actions/workflows/windows.yml?query=branch%3Amain+is%3Asuccess).
2. Download `omsubsys-blood-windows-x64` and extract the whole folder.
3. Run `omsubsys.exe` and add your machine.

### Linux

Needs Ubuntu 26.04 with GNOME, on an x86-64-v3 processor (most since 2013 to 2015). Remote machines only.

1. Download the `.deb` from [Releases](https://github.com/omsubsys/omsubsys/releases/latest).
2. Run `sudo apt install ./omsubsys-*.deb` in that folder.
3. Open `omsubsys` from the app grid and choose **Use SSH…**.

[Using, upgrading and troubleshooting on Linux](docs/linux.md)

## Known limits

- Local VMs are macOS only.
- There is no audio or file sharing yet.
- Linux has [more](docs/linux.md#known-limits).

## Development

See [building and testing](docs/development.md) and the [architecture](docs/architecture.md).

## License

[Apache 2.0](LICENSE). Use, change and sell it freely, but if you distribute it or anything built from it, you must credit Scott Murray by including the attribution in [NOTICE](NOTICE).
