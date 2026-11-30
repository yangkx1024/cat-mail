# resvg, which draws the app's icon for the macOS and Windows packages: from crates.io, at
# the version pinned here. Sourced by build-dmg.sh and build-windows.sh; release.yml caches
# what it installs by this version.
# shellcheck shell=bash

resvg_version=0.49.0

# install_resvg <tools>: sets `resvg` to resvg in <tools>/bin, installed there first
# unless that is this version already.
install_resvg() {
  resvg=$1/bin/resvg
  [[ ! -e $resvg.exe ]] || resvg=$resvg.exe
  if [[ ! -x $resvg || $("$resvg" --version) != "$resvg_version" ]]; then
    CARGO_TARGET_DIR=$1/build cargo install --locked --quiet --root "$1" \
      --version "$resvg_version" resvg
    resvg=$1/bin/resvg
    [[ ! -e $resvg.exe ]] || resvg=$resvg.exe
  fi
}
