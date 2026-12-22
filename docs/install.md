# Installation

Install and sign in to at least one [supported agent](providers.md) first.
Packages, when a preview is published, are in
[Releases](https://github.com/OnishellT/traziel/releases) with a `SHA256SUMS`
file. You can also [build from source](building.md).

## Linux (x86_64)

```sh
sudo apt install ./traziel_*_amd64.deb    # Ubuntu / Debian
sudo dnf install ./traziel-*.x86_64.rpm   # Fedora / Enterprise Linux 10
```

Or the AppImage, kept somewhere you can write to:

```sh
chmod +x Traziel_*_amd64.AppImage
./Traziel_*_amd64.AppImage
```

A working Vulkan driver is required.

## macOS

Open the `.dmg` for your Mac (`aarch64` for Apple silicon, `x64` for Intel) and
drag Traziel to Applications. Without Apple notarization macOS blocks the first
launch: allow it in **System Settings → Privacy & Security → Open Anyway**.

## Windows

Run `Traziel_*_x64-setup.exe`. The installer is not signed, so SmartScreen asks
first: **More info → Run anyway**.

## Check a download

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify <file> --repo OnishellT/traziel
```
