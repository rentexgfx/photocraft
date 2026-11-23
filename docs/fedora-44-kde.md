# PhotoCraft development on Fedora 44 KDE Plasma

Run these commands in Konsole from a regular Fedora KDE Plasma Desktop session.

## 1. Install the build tools

```bash
sudo dnf install git curl gcc gcc-c++ make cmake perl pkgconf-pkg-config \
  libxkbcommon-devel wayland-devel libX11-devel libXrandr-devel libXi-devel \
  mesa-libGL-devel gtk3-devel vulkan-loader vulkan-tools
```

For Intel and AMD GPUs using Mesa, install `mesa-vulkan-drivers`. If you use the
proprietary NVIDIA driver, use its Vulkan driver. Check what Vulkan can see from
your Plasma session.

```bash
vulkaninfo --summary
```

The workspace requires Rust stable 1.95 or newer. If Rustup is missing, install
it once as your regular user using the [official Rust installer](https://rust-lang.org/install).

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
rustup update stable
rustup default stable
rustup component add rustfmt clippy
rustc --version
cargo --version
```

If Rustup is already installed, start with `rustup update stable`.

## 2. Clone your fork and launch PhotoCraft

On GitHub, open your fork and copy its HTTPS clone URL. To build a branch other
than the fork's default branch, switch to it before fetching the Cargo dependencies.

```bash
read -r -p 'HTTPS URL of your PhotoCraft fork: ' fork_url
git clone "$fork_url" photocraft
cd photocraft
git branch -r
# If needed, run git switch --track origin/<branch>.
cargo fetch --locked
cargo run --locked --release -p photocraft
```

To check the headless CLI or accept HEIC/HEIF photos in the desktop app, use the
corresponding command.

```bash
cargo run --locked -p photocraft-cli -- --version
cargo run --locked --release -p photocraft --features heif
```

## 3. Run the development checks

```bash
rustup target add wasm32-unknown-unknown
export PHOTOCRAFT_NO_PRINT=1 LPDEST=photocraft-no-such-printer
cargo fmt --all -- --check
cargo test --locked -p photocraft-engine -p photocraft-io -p photocraft-ui-egui
cargo xtask layers
cargo xtask panel-commands
cargo xtask wasm
```

See the [contributor checklist](../AGENTS.md#5-before-you-finish-a-task) for
checks specific to the crates you change, including Clippy and the format corpora.
To enable bundled fonts and UI translations, follow the
[fonts](development.md#fonts-craft-fonts) and
[translations](development.md#translations-craft-i18n) setup.

## Optional workflows

- **Web build.** Install `wasm32-unknown-unknown` as above, then run
  `cargo install trunk --locked --version 0.21.14`. From `apps/photocraft-web`,
  run `trunk serve --release` and open `http://127.0.0.1:8765`.
- **Replace an installed RPM with your local build.** Install `procps-ng` and
  put [nFPM](https://nfpm.goreleaser.com/docs/install/) on `PATH`. With PhotoCraft
  and its CLI closed, run `cargo xtask install-local` from the repository root
  as your regular user. The installer uses `sudo` for package replacement.
  [Local install details](development.md#build-and-replace-an-installed-copy).
- **KDE file and print dialogs.** If a Wayland portal request fails, check
  `rpm -q xdg-desktop-portal xdg-desktop-portal-kde` and inspect the current
  session logs with `journalctl --user -b -u xdg-desktop-portal`. Install any
  missing portal packages and sign out and back in.
  [Fedora KDE portal package](https://packages.fedoraproject.org/pkgs/xdg-desktop-portal-kde/xdg-desktop-portal-kde/).

[Fedora KDE Plasma Desktop 44](https://www.fedoraproject.org/kde/download/) ·
[Fedora Vulkan loader](https://packages.fedoraproject.org/pkgs/vulkan-loader/vulkan-loader/) ·
[Fedora Mesa Vulkan drivers](https://packages.fedoraproject.org/pkgs/mesa/mesa-vulkan-drivers/)
