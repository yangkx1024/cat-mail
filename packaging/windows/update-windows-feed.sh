#!/usr/bin/env bash
# catmail's Windows update feed (docs/architecture/packaging.md, "Windows"):
#
#   packaging/windows/update-windows-feed.sh [--test-key] <feed> <build>...
#   packaging/windows/update-windows-feed.sh --check <feed>
#
# The first adds the builds build-windows.sh made (its catmail-<version>-<arch>
# directories) to <feed>, a local copy of the feed's directory (a missing or empty one
# starts it): vpk packs each into its architecture's channel, win-x64 or win-arm64, as a
# full package and a delta from the newest version there, and makes the installer,
# target/windows/setup/catmail-<version>-<arch>-setup.exe. vpk writes the channel's feed,
# releases.<channel>.json, from the packages it finds there, so <feed> must hold them all:
# each channel keeps its newest four versions, and loses the packages of older ones. Each
# feed is signed (releases.<channel>.json.sig) with the private key CATMAIL_FEED_KEY
# names (PKCS#8 PEM), the half of packaging/windows/catmail-feed.pem that installed apps
# verify with; or, with --test-key, with a key made for the run, which no installed app
# takes.
#
# --check checks the published feed through the CDN, as installed apps read it: each of
# <feed>'s channels is served as it is there, signed by the apps' key, with its newest
# packages.
#
# Needs openssl, curl and the .NET SDK: vpk, the version Cargo.lock has the velopack crate
# at (they go together: the crate runs the Update.exe vpk packs), is installed into
# target/windows/tools. Packs on Linux too.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
out=$repo/target/windows
tools=$out/tools
public=$repo/packaging/windows/catmail-feed.pem
# Where installed apps read the feed (`URL` in catmail-frontend's system/update/feed.rs).
url=https://catmail.yangkx.net/windows/
# The versions a channel keeps, the newest one included: the three before it update by
# deltas, older ones by the full package.
keep=4
# Who "Installed apps" says publishes it: the developer the AppStream metadata names
# (tests/packaging.rs checks they agree).
authors="Kexuan Yang"

die() {
  echo "error: $*" >&2
  exit 1
}

for tool in openssl curl; do
  command -v "$tool" > /dev/null || die "needs $tool"
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# verify <feed file> <public key>: its signature, next to it, is the key's.
verify() {
  openssl pkeyutl -verify -pubin -inkey "$2" -rawin -in "$1" -sigfile "$1.sig" > /dev/null ||
    die "$(basename "$1").sig isn't a signature of it by $(basename "$2")"
}

# versions: the versions of the packages named on stdin, oldest first, once each.
versions() {
  sed 's/^catmail-\([^-]*\)-.*\.nupkg$/\1/' | sort -uV
}

# file_names <feed file>: the packages it lists.
file_names() {
  grep -o '"FileName":"[^"]*"' "$1" | sed 's/^"FileName":"//; s/"$//'
}

# has <version> <full|delta>: whether the channel's package is in the feed's directory.
has() {
  [[ -e $feed/catmail-$1-$channel-$2.nupkg ]]
}

if [[ ${1:-} == --check ]]; then
  [[ $# -eq 2 ]] || die "usage: $0 --check <feed>"
  feeds=("$2"/releases.*.json)
  [[ -e ${feeds[0]} ]] || die "$2 has no feed"
  for local_feed in "${feeds[@]}"; do
    name=$(basename "$local_feed")
    curl -fsSL --retry 3 -o "$work/$name" "$url$name"
    curl -fsSL --retry 3 -o "$work/$name.sig" "$url$name.sig"
    cmp -s "$work/$name" "$local_feed" || die "$url$name isn't the feed in $2"
    verify "$work/$name" "$public"
    # The newest version's packages (listed first), served at their length.
    newest=$(file_names "$local_feed" | head -n 1 | sed 's/-[^-]*-[^-]*-full\.nupkg$//')
    while read -r package; do
      [[ $package == "$newest"-* ]] || continue
      length=$(curl -fsSIL --retry 3 "$url$package" | tr -d '\r' |
        awk 'tolower($1) == "content-length:" { n = $2 } END { print n }')
      [[ $length == "$(wc -c < "$2/$package")" ]] || die "$url$package isn't served whole"
    done < <(file_names "$local_feed")
    echo "$url$name offers ${newest#catmail-}"
  done
  exit
fi

test_key=false
if [[ ${1:-} == --test-key ]]; then
  shift
  test_key=true
fi
[[ $# -ge 2 ]] || die "usage: $0 [--test-key] <feed> <build>..."
feed=$1
shift
mkdir -p "$feed"
if [[ $test_key == true ]]; then
  # What was signed with another key: a new one can't vouch for it.
  [[ -z $(ls -A "$feed") ]] || die "--test-key needs a new feed"
  key=$work/test-key.pem
  openssl genpkey -algorithm ed25519 -out "$key" 2> /dev/null
  public=$work/test-key.pub.pem
  openssl pkey -in "$key" -pubout -out "$public"
else
  key=${CATMAIL_FEED_KEY:-}
  [[ -n $key ]] || die "no CATMAIL_FEED_KEY, the feed's private key"
  cmp -s <(openssl pkey -in "$key" -pubout -outform DER) \
    <(openssl pkey -pubin -in "$public" -outform DER) ||
    die "CATMAIL_FEED_KEY isn't the private half of $(basename "$public")"
fi

vpk_version=$(awk '$0 == "name = \"velopack\"" { getline; gsub(/^version = "|"$/, ""); print; exit }' \
  "$repo/Cargo.lock")
[[ -n $vpk_version ]] || die "Cargo.lock has no velopack"
vpk=$tools/vpk-$vpk_version/vpk
if [[ ! -e $vpk && ! -e $vpk.exe ]]; then
  dotnet tool install --tool-path "$tools/vpk-$vpk_version" vpk --version "$vpk_version"
fi
# vpk packs for the system it runs on unless told otherwise.
directive=()
case $(uname -s) in
  MINGW* | MSYS*) ;;
  *) directive=('[win]') ;;
esac

notes=()
[[ -z ${CATMAIL_RELEASE_NOTES:-} ]] || notes=(--releaseNotes "$CATMAIL_RELEASE_NOTES")
rm -rf "$out/setup"
mkdir -p "$out/setup"

declare -A channels=()
for build in "$@"; do
  build=${build%/}
  name=$(basename "$build")
  arch=${name##*-}
  version=${name#catmail-}
  version=${version%-"$arch"}
  case $arch in
    x86_64) channel=win-x64 ;;
    aarch64) channel=win-arm64 ;;
    *) die "$build isn't a build of build-windows.sh" ;;
  esac
  # Ordered as Velopack orders versions (semver) only without a prerelease part.
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "$version isn't a version like 1.2.3"
  [[ -f $build/app/catmail-gui.exe && -f $build/catmail.ico ]] ||
    die "$build isn't a build of build-windows.sh"
  [[ -z ${channels[$channel]:-} ]] || die "two builds for $channel"
  channels[$channel]=1

  # The others there, oldest first: none newer than this one. This version again (a run
  # again) is packed afresh.
  mapfile -t older < <(find "$feed" -maxdepth 1 -name "catmail-*-$channel-*.nupkg" -printf '%f\n' |
    versions | grep -vxF "$version")
  [[ ${#older[@]} -eq 0 ]] || printf '%s\n' "${older[-1]}" "$version" | sort -VC ||
    die "$channel has ${older[-1]}, newer than $version"
  rm -f "$feed/catmail-$version-$channel-"{full,delta}.nupkg
  # Kept, down from the newest: an unbroken chain, so that an installation of any version
  # the feed has updates by deltas alone (Velopack takes every delta newer than its own
  # package, wherever the first starts from). The newest needs its full package, which
  # vpk makes the new delta from; each one above the oldest its delta, from the one below.
  # An upload that stopped halfway can leave either out: the versions it cuts off are
  # dropped, and take the full package.
  kept=()
  for ((i = ${#older[@]} - 1; i >= 0; i--)); do
    there=${older[i]}
    if [[ ${#kept[@]} -eq 0 ]]; then
      link=("$there" full)
    else
      link=("${kept[-1]}" delta)
    fi
    if [[ ${#kept[@]} -lt $((keep - 1)) ]] && has "${link[@]}"; then
      kept+=("$there")
      continue
    fi
    [[ ${#kept[@]} -eq $((keep - 1)) ]] || echo "warning: $channel's $there is cut off the deltas" >&2
    rm -f "$feed/catmail-$there-$channel-"{full,delta}.nupkg
  done

  # The AUMID nsh registers the app's toasts under and groups its taskbar button by
  # (`APP_ID`), for the shortcut; the packId, the installation's directory, is shorter on
  # purpose: nsh keeps the web views' data in %LOCALAPPDATA%\<APP_ID>.
  "$vpk" "${directive[@]}" pack --yes --skip-updates --legacyConsole \
    --packId catmail --packVersion "$version" --packTitle catmail --packAuthors "$authors" \
    --packDir "$build/app" --mainExe catmail-gui.exe --icon "$build/catmail.ico" \
    --channel "$channel" --runtime "$channel" --aumid net.yangkx.catmail \
    --shortcuts StartMenuRoot --framework webview2 --noPortable \
    "${notes[@]}" --outputDir "$feed"
  mv "$feed/catmail-$channel-Setup.exe" "$out/setup/catmail-$version-$arch-setup.exe"
  # What else vpk writes: for its own upload command and Squirrel's clients.
  rm -f "$feed/assets.$channel.json" "$feed/RELEASES-$channel"

  # The feed lists the packages there, this version's first, and nothing else.
  releases=$feed/releases.$channel.json
  mapfile -t listed < <(file_names "$releases")
  [[ ${listed[0]:-} == "catmail-$version-$channel-full.nupkg" ]] ||
    die "$(basename "$releases") doesn't offer $version first"
  mapfile -t chain < <(printf '%s\n' "${listed[@]}" | versions)
  for there in "${chain[@]:1}"; do
    printf '%s\n' "${listed[@]}" | grep -qx "catmail-$there-$channel-delta.nupkg" ||
      die "$(basename "$releases") has no delta to $there"
  done
  cmp -s <(printf '%s\n' "${listed[@]}" | sort) \
    <(find "$feed" -maxdepth 1 -name "catmail-*-$channel-*.nupkg" -printf '%f\n' | sort) ||
    die "$(basename "$releases") doesn't list the packages there"

  openssl pkeyutl -sign -inkey "$key" -rawin -in "$releases" -out "$releases.sig"
  verify "$releases" "$public"
  echo "$channel: ${listed[*]}"
done
ls -l "$out/setup"
