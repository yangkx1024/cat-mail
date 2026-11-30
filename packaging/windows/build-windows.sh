#!/usr/bin/env bash
# Builds catmail-gui and the catmail CLI in release for Windows on this machine's
# architecture (x86_64 or aarch64), in Git Bash, with MSVC:
#
#   target/windows/catmail-<version>-<arch>/app/        what an installation's current\
#                                                       holds: catmail-gui.exe, the licenses
#   target/windows/catmail-<version>-<arch>/catmail.ico the installer's icon, the exe's too
#   target/windows/catmail-<version>-<arch>-windows.zip the CLI
#
# update-windows-feed.sh packs the directory into the installer and the update. The CRT
# is linked in, so neither needs the Visual C++ runtime, and the WebView2 loader is too
# (webview2-com's static one). Needs the Windows SDK (rc.exe, for the exe's icon and
# version), rustup's llvm-tools component (to check what the binaries load) and the
# network (resvg from crates.io).
set -euo pipefail

die() {
  echo "error: $*" >&2
  exit 1
}

repo=$(cd "$(dirname "$0")/../.." && pwd)
target_dir=${CARGO_TARGET_DIR:-$repo/target}
[[ $target_dir == /* ]] || target_dir=$PWD/$target_dir
export CARGO_TARGET_DIR=$target_dir
out=$target_dir/windows
tools=$out/tools
# Renders the icon. From crates.io, pinned: the version build-dmg.sh renders macOS's with.
resvg_version=$(sed -n 's/^resvg_version=//p' "$repo/packaging/macos/build-dmg.sh")
[[ -n $resvg_version ]] || die "no resvg_version in build-dmg.sh"
# The icon's images: the small and large icons at 100% to 300% scaling, and Explorer's
# views up to its largest (Windows reads PNG images in an icon since Vista).
icon_sizes=(16 20 24 32 40 48 64 96 128 256)

host=$(rustc -vV | sed -n 's/^host: //p')
case $host in
  x86_64-pc-windows-msvc) arch=x86_64 machine=coff-x86-64 ;;
  aarch64-pc-windows-msvc) arch=aarch64 machine=coff-arm64 ;;
  *) die "build on Windows with MSVC, not $host" ;;
esac
objdump=$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-objdump.exe
[[ -x $objdump ]] || die "needs llvm-objdump: rustup component add llvm-tools"
system32=$(cygpath -u "$SYSTEMROOT")/System32

# check_binary <file>: built for this architecture, and loading only what Windows has:
# no Visual C++ runtime (nothing installs it) and no WebView2Loader.dll (not shipped).
check_binary() {
  local name dll
  name=$(basename "$1")
  "$objdump" -f "$1" | grep -qF "file format $machine" || die "$name isn't built for $arch"
  while read -r dll; do
    case ${dll,,} in
      vcruntime* | msvcp* | ucrtbase* | api-ms-win-crt-* | concrt* | webview2loader.dll)
        die "$name loads $dll, which isn't part of Windows" ;;
      # API sets: names the system maps, not files.
      api-ms-win-* | ext-ms-win-*) ;;
      *) [[ -e $system32/$dll ]] || die "$name loads $dll, which isn't part of Windows" ;;
    esac
  done < <("$objdump" -p "$1" | sed -n 's/^ *DLL Name: //p' | tr -d '\r')
}

# le <bytes> <value>: <value> as that many little-endian bytes.
le() {
  local i
  for ((i = 0; i < $1; i++)); do
    # shellcheck disable=SC2059 # the format is the byte
    printf "\\x$(printf %02x $((($2 >> (8 * i)) & 255)))"
  done
}

# write_ico <ico> <png>...: an icon of the PNGs, each named <size>.png: the header, an
# entry per image (its side, 0 for 256; 32 bits; its length and where it starts), then
# the images.
write_ico() {
  local ico=$1 png side length
  shift
  local offset=$((6 + 16 * $#))
  {
    le 2 0
    le 2 1
    le 2 $#
    for png; do
      side=$(basename "$png" .png)
      length=$(wc -c < "$png")
      le 1 $((side % 256))
      le 1 $((side % 256))
      le 2 0
      le 2 1
      le 2 32
      le 4 "$length"
      le 4 "$offset"
      offset=$((offset + length))
    done
    cat "$@"
  } > "$ico"
}

resvg=$tools/bin/resvg.exe
if [[ ! -x $resvg || $("$resvg" --version) != "$resvg_version" ]]; then
  CARGO_TARGET_DIR=$tools/build cargo install --locked --quiet --root "$tools" \
    --version "$resvg_version" resvg
fi

pkgid=$(cargo pkgid -p catmail-gui --manifest-path "$repo/Cargo.toml")
version=${pkgid##*[#@]}
build=$out/catmail-$version-$arch
rm -rf "$build"
mkdir -p "$build/app" "$out/icon"

# The light icon as it is: Windows' icons fill their square. Replaced only when it
# changed: the exe is built again when it is.
pngs=()
for size in "${icon_sizes[@]}"; do
  "$resvg" -w "$size" -h "$size" "$repo/crates/catmail-frontend/assets/app-icon/catmail-light.svg" \
    "$out/icon/$size.png"
  pngs+=("$out/icon/$size.png")
done
icon=$out/icon/catmail.ico
write_ico "$icon.new" "${pngs[@]}"
if cmp -s "$icon.new" "$icon"; then
  rm "$icon.new"
else
  mv "$icon.new" "$icon"
fi
cp "$icon" "$build/catmail.ico"

# One build for both, as on macOS. The CRT statically, which the cc crate follows for the
# C it builds (SQLite, ring). For the target named, so the flag stays off build scripts
# and proc macros, and the binaries in target/<host>/: a plain release build keeps its own.
CATMAIL_WINDOWS_ICON=$(cygpath -w "$icon") \
  RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --locked --target "$host" -p catmail-gui -p catmail-cli \
  --manifest-path "$repo/Cargo.toml"
gui=$target_dir/$host/release/catmail-gui.exe
cli=$target_dir/$host/release/catmail.exe
check_binary "$gui"
check_binary "$cli"

cp "$gui" "$repo/LICENSE-MIT" "$repo/LICENSE-APACHE" "$build/app/"

name=catmail-$version-$arch-windows
rm -rf "$out/cli" "$out/$name.zip"
mkdir -p "$out/cli/$name"
cp "$cli" "$repo/LICENSE-MIT" "$repo/LICENSE-APACHE" "$out/cli/$name/"
# Windows' own tar, which writes zips (Git Bash's doesn't).
(cd "$out/cli" && "$system32/tar.exe" -a -c -f "../$name.zip" "$name")
echo "$build"
echo "$out/$name.zip"
