#!/usr/bin/env bash
# Invoked by cargo xtask install-local with the reserved build number and artifact directories.
set -euo pipefail

: "${PHOTOCRAFT_VERSION:?Run cargo xtask install-local.}"
: "${PHOTOCRAFT_LOCAL_BUILD:?Run cargo xtask install-local.}"
: "${CARGO_TARGET_DIR:?Run cargo xtask install-local.}"
: "${DIST:?Run cargo xtask install-local.}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

fail() { echo "error: $*" >&2; exit 1; }

installed_deb() {
  if command -v dpkg-query >/dev/null; then
    local result
    result="$(dpkg-query -W -f='${db:Status-Status} ${Version} ${Architecture}\n' photocraft 2>/dev/null)" || return 0
    # Keep partial installations visible so they can't be mistaken for a different package format.
    printf '%s\n' "$result" | grep -v '^config-files ' || :
  fi
}

installed_rpm() {
  if command -v rpm >/dev/null; then
    local result
    result="$(rpm -q --qf '%{EVR} %{RELEASE} %{ARCH}\n' photocraft 2>/dev/null)" || return 0
    printf '%s\n' "$result"
  fi
}

assert_closed() {
  local status
  if pgrep -x 'photocraft|photocraft-cli' >/dev/null; then
    fail 'Save your work and close PhotoCraft and its CLI before replacing the installation.'
  else
    status=$?
    [[ $status == 1 ]] || fail "Could not check running PhotoCraft processes (pgrep exit $status)."
  fi
}

assert_build_version() {
  local result
  result="$("$1" --version)" || fail "Could not verify $1 --version."
  case "$result" in
    "photocraft-cli $PHOTOCRAFT_VERSION ($PHOTOCRAFT_LOCAL_BUILD)"|"photocraft-cli $PHOTOCRAFT_VERSION ("*", $PHOTOCRAFT_LOCAL_BUILD)") ;;
    *) fail "Expected $PHOTOCRAFT_LOCAL_BUILD from $1 --version. Got: $result" ;;
  esac
}

arch="$(uname -m)"
case "$arch" in
  x86_64) deb_arch=amd64 ;;
  aarch64|arm64) arch=aarch64; deb_arch=arm64 ;;
  riscv64) deb_arch=riscv64 ;;
  *) fail "Unsupported PhotoCraft architecture: $arch" ;;
esac

deb="$(installed_deb)"
rpm_package="$(installed_rpm)"
if [[ -n "$deb" && -z "$rpm_package" && "$deb" != *$'\n'* && "$deb" == "installed "*" $deb_arch" ]]; then
  format=deb
  read -r _ installed_version _ <<<"$deb"
  release=1
  if [[ "$installed_version" == *-* ]]; then release="${installed_version##*-}"; fi
elif [[ -n "$rpm_package" && -z "$deb" && "$rpm_package" != *$'\n'* && "$rpm_package" == *" $arch" ]]; then
  format=rpm
  read -r _ release _ <<<"$rpm_package"
else
  fail 'Expected one fully installed native PhotoCraft DEB or RPM.'
fi

for tool in nfpm pgrep; do
  command -v "$tool" >/dev/null || fail "Required command not found: $tool"
done
privileged=()
if (( EUID != 0 )); then
  command -v sudo >/dev/null || fail 'sudo is required to replace the installed PhotoCraft package.'
  privileged=(sudo --)
fi
assert_closed
unset CROSS_TARGET CROSS_ARCH CROSS_COMPILE EMULATOR CARGO_BUILD_TARGET
package="$DIST/photocraft-$PHOTOCRAFT_VERSION-linux-$arch.$format"
trap 'if [[ -f "$package" ]]; then echo "Local PhotoCraft package: $package" >&2; fi' EXIT
# Keep a distribution-specific package revision from blocking replacement of the same app version.
PHOTOCRAFT_LOCAL_PACKAGE_RELEASE="$release" bash "$here/package.sh" --formats "$format"

[[ -f "$package" ]] || fail "Expected local package at $package."
assert_build_version "$CARGO_TARGET_DIR/linux-package/root/usr/bin/photocraft-cli"
[[ "$deb" == "$(installed_deb)" && "$rpm_package" == "$(installed_rpm)" ]] ||
  fail 'The PhotoCraft installation changed during the build. Run the command again.'
assert_closed
if [[ "$format" == deb ]]; then
  package_version="$(dpkg-deb -f "$package" Version)"
  if dpkg --compare-versions "$installed_version" gt "$package_version"; then
    fail "Installed PhotoCraft $installed_version is newer than local package $package_version."
  fi
  "${privileged[@]}" apt-get --assume-yes --no-remove --reinstall install "$package"
else
  # RPM rejects downgrades by default, including when --replacepkgs permits the same version.
  "${privileged[@]}" rpm --upgrade --replacepkgs "$package"
fi

assert_build_version /usr/bin/photocraft-cli
echo "Installed PhotoCraft $PHOTOCRAFT_LOCAL_BUILD"
