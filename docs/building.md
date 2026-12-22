# Build from source

You need Node.js 22+ and a current stable Rust toolchain.

## Platform dependencies

**Ubuntu / Debian**

```sh
sudo bash scripts/install-linux-deps.sh
```

**Fedora / Enterprise Linux 10** (on EL, enable CRB and EPEL first)

```sh
sudo dnf install clang gcc-c++ cmake ninja-build pkgconf-pkg-config \
  fontconfig-devel freetype-devel libxcb-devel libxkbcommon-devel \
  libxkbcommon-x11-devel wayland-devel alsa-lib-devel libX11-devel libX11-xcb \
  mesa-libEGL-devel vulkan-loader-devel dbus-devel
```

**macOS**: Xcode with the macOS components (Xcode 26 also needs
`xcodebuild -downloadComponent MetalToolchain`).

**Windows**: the MSVC toolchain and the Visual Studio C++ build tools.

## Commands

```sh
npm run native:dev     # launch with a separate development database
npm run native:build   # optimized app under crates/traziel-gpui/target/release
npm run native:check   # script tests, formatting, Clippy and Rust tests
```

An optimized build uses the data of an installed Traziel. On macOS it is
`crates/traziel-gpui/target/release/Traziel.app`; elsewhere, a single executable.

## Continuous integration

| Workflow | When | What |
| --- | --- | --- |
| [CI](../.github/workflows/ci.yml) | every push to `main` and pull request | Script tests, formatting and workflow lint; Clippy and tests of the core on Linux, macOS and Windows; Clippy, tests and build of the app; the prototype |
| [Security](../.github/workflows/security.yml) | push, pull request and weekly | Secret scan and known vulnerabilities in Rust and npm dependencies |
| [Release](../.github/workflows/release.yml) | a `v*` tag, or by hand without publishing | Packages for each platform, checksums and the GitHub release |

## Publish a preview

Write the notes in [release-notes.md](native/release-notes.md), then push a tag
such as `v0.16.0-preview.1`:

Rename the `[Unreleased]` heading of `CHANGELOG.md` to `## [0.16.0-preview.1]`
first: What's New shows the entry of the running version.

```sh
git tag v0.16.0-preview.1 && git push origin v0.16.0-preview.1
```

It works without any secret. Two things are optional:

- **Apple signing and notarization**: secrets `APPLE_CERTIFICATE` (base64 of the
  `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`,
  `APPLE_API_KEY`, `APPLE_API_ISSUER` and `APPLE_API_KEY_P8`. Without them the
  Mac app is signed locally and macOS warns on the first launch.
- **Automatic updates**: create a key pair with
  `npm ci && npx tauri signer generate -w traziel-updater.key`, keep the private key safe,
  and set the secrets `TAURI_SIGNING_PRIVATE_KEY` and
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` and the repository *variable*
  `TRAZIEL_UPDATER_PUBKEY`. Builds made without them never update themselves.
