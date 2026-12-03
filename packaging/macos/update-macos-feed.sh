#!/usr/bin/env bash
# catmail's macOS update feed (docs/architecture/packaging.md, "macOS"):
#
#   packaging/macos/update-macos-feed.sh <feed> <updates>
#   packaging/macos/update-macos-feed.sh --check <feed>
#
# The first adds <updates>, what build-dmg.sh made for Sparkle (target/macos/updates: a
# version's catmail-<version>-aarch64.app.zip, its deltas from older versions and the
# appcast.xml that offers it), to <feed>, a local copy of the feed's directory (a missing
# or empty one starts it). The feed keeps the full updates of its newest three versions,
# which the next version's deltas are made from (build-dmg.sh's CATMAIL_DELTA_FROM), and
# the deltas the appcast lists; older ones are deleted.
#
# --check checks the published feed through the CDN, as installed apps read it: the
# appcast is <feed>'s, and each update it lists is served whole and with a Content-Type
# (without one, macOS names the download "Unknown", and Sparkle, which picks how to
# unpack an update by its extension, can't unpack a delta).
#
# Needs bash 4, GNU find (CI runs it on Linux) and curl.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
arch=aarch64
# The versions the feed keeps the full update of, the newest one included: the next
# version is made a delta from each, so the three before it update by deltas, older ones
# by the full update.
keep=3

die() {
  echo "error: $*" >&2
  exit 1
}

# Where installed apps read the appcast (SUFeedURL in the app's Info.plist), and the
# directory that serves the updates next to it.
feed_url=$(sed -n '/<key>SUFeedURL<\/key>/{n;s/^[[:space:]]*<string>\(.*\)<\/string>$/\1/p;}' \
  "$repo/packaging/macos/Info.plist")
[[ $feed_url == https://*/appcast.xml ]] ||
  die "Info.plist's SUFeedURL isn't an https URL of an appcast.xml"
url=${feed_url%/*}/

command -v curl > /dev/null || die "needs curl"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# updates <appcast>: the files it lists (full updates and deltas), each served from $url.
updates() {
  local link name
  while read -r link; do
    name=${link#"$url"}
    [[ $url$name == "$link" && -n $name && $name != */* ]] ||
      die "$(basename "$1") lists $link, not a file of $url"
    echo "$name"
  done < <(grep -oE '<enclosure [^>]*url="[^"]*"' "$1" | sed -E 's/.*url="([^"]*)"$/\1/')
}

if [[ ${1:-} == --check ]]; then
  [[ $# -eq 2 ]] || die "usage: $0 --check <feed>"
  appcast=$2/appcast.xml
  [[ -f $appcast ]] || die "$2 has no appcast.xml"
  # Not in a process substitution, which would only stop its own shell when it dies.
  listed=$(updates "$appcast")
  curl -fsSL --retry 3 -o "$work/appcast.xml" "$feed_url"
  cmp -s "$work/appcast.xml" "$appcast" || die "$feed_url isn't the appcast in $2"
  while read -r name; do
    headers=$(curl -fsSIL --retry 3 "$url$name" | tr -d '\r')
    length=$(awk 'tolower($1) == "content-length:" { n = $2 } END { print n }' <<< "$headers")
    type=$(awk 'tolower($1) == "content-type:" { t = $2 } END { print t }' <<< "$headers")
    [[ $length == "$(wc -c < "$2/$name")" ]] || die "$url$name isn't served whole"
    [[ -n $type ]] || die "$url$name is served without a Content-Type"
  done <<< "$listed"
  version=$(sed -n 's/.*<sparkle:version>\(.*\)<\/sparkle:version>.*/\1/p' "$appcast" | head -n 1)
  echo "$feed_url offers $version"
  exit
fi

[[ $# -eq 2 ]] || die "usage: $0 <feed> <updates>"
feed=$1
updates_dir=${2%/}
appcast=$updates_dir/appcast.xml
[[ -f $appcast ]] || die "$updates_dir has no appcast.xml"
zips=("$updates_dir"/catmail-*-"$arch".app.zip)
[[ ${#zips[@]} -eq 1 && -f ${zips[0]} ]] || die "$updates_dir doesn't hold one version's update"
version=$(basename "${zips[0]}" "-$arch.app.zip")
version=${version#catmail-}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "$version isn't a version like 1.2.3"
grep -qF "<sparkle:version>$version</sparkle:version>" "$appcast" ||
  die "appcast.xml doesn't offer $version"
# The appcast lists what's there besides itself, and nothing else.
listed=$(updates "$appcast" | sort)
cmp -s <(echo "$listed") \
  <(find "$updates_dir" -mindepth 1 -maxdepth 1 ! -name appcast.xml -printf '%f\n' | sort) ||
  die "appcast.xml doesn't list the updates in $updates_dir"

mkdir -p "$feed"
# The older versions there, newest first: none newer than this one. This version again (a
# run again) replaces its update and deltas.
mapfile -t older < <(find "$feed" -maxdepth 1 -name "catmail-*-$arch.app.zip" -printf '%f\n' |
  sed "s/^catmail-\(.*\)-$arch\.app\.zip$/\1/" |
  grep -vxF "$version" | sort -rV)
[[ ${#older[@]} -eq 0 ]] || printf '%s\n' "${older[0]}" "$version" | sort -VC ||
  die "the feed has ${older[0]}, newer than $version"

cp "$updates_dir"/* "$feed/"
for there in "${older[@]:$((keep - 1))}"; do
  rm "$feed/catmail-$there-$arch.app.zip"
done
# Deltas to older versions, which the appcast no longer lists.
for delta in "$feed"/*.delta; do
  [[ -e $delta ]] || continue
  grep -qxF "$(basename "$delta")" <<< "$listed" || rm "$delta"
done
ls -l "$feed"
