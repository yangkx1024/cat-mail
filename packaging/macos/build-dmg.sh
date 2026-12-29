#!/usr/bin/env bash
# Builds catmail-gui and the catmail CLI in release for Apple silicon, bundles the GUI as
# catmail.app (with the Sparkle updater) in a disk image and packs the CLI as a tarball:
#
#   target/macos/catmail-<version>-aarch64.dmg
#   target/macos/catmail-<version>-aarch64-macos.tar.gz
#
# Signs with the Developer ID Application identity CATMAIL_SIGN_IDENTITY (a name or
# SHA-1 in the keychain) of the team CATMAIL_TEAM_ID, and has Apple notarize the result
# when CATMAIL_NOTARY_KEY (an App Store Connect API key file), CATMAIL_NOTARY_KEY_ID and
# CATMAIL_NOTARY_ISSUER are set too. Without a Developer ID identity it signs with the
# persistent local identity made by packaging/macos/local-signing.sh when that exists
# (so rebuilds keep access to the macOS keychain items they created), and otherwise
# signs ad hoc: a package that runs on this Mac only, enough to check the packaging.
# Needs Xcode (codesign, notarytool) and the network (resvg from crates.io, Sparkle from
# its GitHub release).
#
# With CATMAIL_UPDATE_KEY too (a file holding Sparkle's private EdDSA key), a notarized
# build also makes what Sparkle updates from, for the release to publish:
#
#   target/macos/updates/catmail-<version>-aarch64.app.zip
#   target/macos/updates/catmail<version>-<older version>.delta
#   target/macos/updates/appcast.xml
#
# update-macos-feed.sh adds them to the feed, which serves them next to appcast.xml: the
# directory of the Info.plist's SUFeedURL. CATMAIL_DELTA_FROM, if set, is a directory of
# the feed's catmail-<version>-aarch64.app.zip, as it serves them: a delta from each
# version older than this one where it saves enough. CATMAIL_RELEASE_NOTES, a Markdown
# file the feed shows as this version's notes.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
here=$repo/packaging/macos
target_dir=${CARGO_TARGET_DIR:-$repo/target}
[[ $target_dir == /* ]] || target_dir=$PWD/$target_dir
export CARGO_TARGET_DIR=$target_dir
out=$target_dir/macos
tools=$out/tools
arch=aarch64

# The oldest macOS the app says it runs on (Info.plist), and the one the binaries are
# linked for. Not tried on anything older than the build machine.
min_macos=12.0
export MACOSX_DEPLOYMENT_TARGET=$min_macos
# The updater the app embeds. Sparkle publishes no checksums: the hash is of the archive
# its GitHub release served when this version was pinned.
sparkle_version=2.10.1
sparkle_sha256=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27

dev_identity=${CATMAIL_SIGN_IDENTITY:-}
identity=$dev_identity
team=${CATMAIL_TEAM_ID:-}
notary_key=${CATMAIL_NOTARY_KEY:-}
update_key=${CATMAIL_UPDATE_KEY:-}
delta_from=${CATMAIL_DELTA_FROM:-}
release_notes=${CATMAIL_RELEASE_NOTES:-}
local_signing_dir=${CATMAIL_LOCAL_SIGNING_DIR:-"$HOME/Library/Application Support/Catmail-Local-Signing"}
local_keychain=$local_signing_dir/catmail-signing.keychain-db
local_password_file=$local_signing_dir/keychain-password
local_identity=0

die() {
  echo "error: $*" >&2
  exit 1
}

[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || die "build on an Apple silicon Mac"
if [[ -z $dev_identity && -f $local_keychain && -f $local_password_file ]]; then
  local_password=$(<"$local_password_file")
  security unlock-keychain -p "$local_password" "$local_keychain" >/dev/null
  if security find-identity -p codesigning "$local_keychain" 2>/dev/null |
    grep -q '"Catmail Local Signing"'; then
    identity="Catmail Local Signing"
    local_identity=1
  fi
fi
[[ -z $identity || -n $team || $local_identity == 1 ]] ||
  die "CATMAIL_SIGN_IDENTITY needs CATMAIL_TEAM_ID"
# Locally signed builds keep account passwords in a private keychain outside
# ~/Library/Keychains, avoiding partition_id ACLs tied to the per-build CDHash.
if [[ $local_identity == 1 ]]; then
  export CATMAIL_LOCAL_KEYCHAIN=1
else
  unset CATMAIL_LOCAL_KEYCHAIN
fi
if [[ -n $notary_key ]]; then
  [[ -n $dev_identity ]] || die "only a Developer ID signature can be notarized"
  [[ -n ${CATMAIL_NOTARY_KEY_ID:-} && -n ${CATMAIL_NOTARY_ISSUER:-} ]] ||
    die "CATMAIL_NOTARY_KEY needs CATMAIL_NOTARY_KEY_ID and CATMAIL_NOTARY_ISSUER"
fi
if [[ -n $update_key ]]; then
  # Sparkle installs an update without Gatekeeper's check: only a notarized app goes out.
  [[ -n $notary_key ]] || die "only a notarized build can be an update"
  feed_url=$(plutil -extract SUFeedURL raw "$here/Info.plist")
  [[ $feed_url == https://*/appcast.xml ]] || die "SUFeedURL isn't an https URL of an appcast.xml"
fi

# check_binary <file>: built for this architecture and macOS, and linked only against
# what every Mac has. A library from Homebrew or Nix would be missing on the user's Mac.
check_binary() {
  local name lib
  name=$(basename "$1")
  [[ $(lipo -archs "$1") == arm64 ]] || die "$name isn't built for arm64 alone"
  vtool -show-build "$1" | grep -qE "^ +minos $min_macos$" ||
    die "$name isn't built for macOS $min_macos"
  while read -r lib; do
    [[ $lib == /System/Library/* || $lib == /usr/lib/* ]] ||
      die "$name links against $lib, which isn't part of macOS"
  done < <(otool -L "$1" | tail -n +2 | awk '{ print $1 }')
}

# sign <codesign options> <path>: the hardened runtime notarization asks for. A secure
# timestamp needs Apple's server, and neither ad hoc nor local signatures can have one.
sign() {
  if [[ $local_identity == 1 ]]; then
    codesign --force --options runtime --keychain "$local_keychain" --sign "$identity" "$@"
  elif [[ -n $identity ]]; then
    codesign --force --options runtime --timestamp --sign "$identity" "$@"
  else
    codesign --force --options runtime --sign - "$@"
  fi
}

# check_signature <path>
check_signature() {
  codesign --verify --strict --deep "$1"
  if [[ -n $identity ]]; then
    local info
    info=$(codesign --display --verbose=2 "$1" 2>&1)
    if [[ $local_identity == 1 ]]; then
      grep -qx "Authority=$identity" <<<"$info" ||
        die "$(basename "$1") isn't signed with the local identity $identity"
    else
      grep -qx "TeamIdentifier=$team" <<<"$info" ||
        die "$(basename "$1") isn't signed by the team $team"
    fi
  fi
}

# count <regex> <file>: how many times the file has it (0 is no failure).
count() {
  { grep -oE "$1" "$2" || true; } | wc -l | tr -d ' '
}

# notarize <file>: submits a zip or disk image and waits for Apple's verdict, printing
# the notary's log when it is anything but Accepted.
notarize() {
  local credentials=(--key "$notary_key" --key-id "$CATMAIL_NOTARY_KEY_ID"
    --issuer "$CATMAIL_NOTARY_ISSUER")
  local result=$out/notarization.plist status id
  # The verdict decides, not the exit status: read it even when the submission failed.
  xcrun notarytool submit "$1" "${credentials[@]}" --wait --timeout 1h \
    --output-format plist > "$result" || true
  status=$(plutil -extract status raw "$result" 2>/dev/null) ||
    die "notarytool gave no verdict on $(basename "$1")"
  if [[ $status != Accepted ]]; then
    id=$(plutil -extract id raw "$result")
    xcrun notarytool log "$id" "${credentials[@]}" >&2 || true
    die "notarizing $(basename "$1") ended $status"
  fi
  echo "notarized $(basename "$1")"
}

# Renders the icon.
# shellcheck source=packaging/resvg.sh
. "$repo/packaging/resvg.sh"
install_resvg "$tools"

sparkle=$tools/sparkle-$sparkle_version
if [[ ! -d $sparkle ]]; then
  archive=$tools/Sparkle-$sparkle_version.tar.xz
  curl -fsSL --retry 3 -o "$archive" \
    "https://github.com/sparkle-project/Sparkle/releases/download/$sparkle_version/Sparkle-$sparkle_version.tar.xz"
  echo "$sparkle_sha256  $archive" | shasum -a 256 -c --quiet - ||
    die "Sparkle-$sparkle_version.tar.xz doesn't match its hash"
  rm -rf "$sparkle.partial"
  mkdir -p "$sparkle.partial"
  tar -xJf "$archive" -C "$sparkle.partial"
  rm "$archive"
  mv "$sparkle.partial" "$sparkle"
fi

# One build for both: built one at a time, each resolves its own features, and the CLI's
# build compiles every dependency they share again.
cargo build --release --locked -p catmail-gui -p catmail-cli --manifest-path "$repo/Cargo.toml"
gui=$target_dir/release/catmail-gui
cli=$target_dir/release/catmail
pkgid=$(cargo pkgid -p catmail-gui --manifest-path "$repo/Cargo.toml")
version=${pkgid##*[#@]}
check_binary "$gui"
check_binary "$cli"

rm -rf "$out/stage"
stage=$out/stage
app=$stage/catmail.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/licenses"
sed -e "s/@VERSION@/$version/g" -e "s/@MIN_MACOS@/$min_macos/g" "$here/Info.plist" \
  > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
cp "$gui" "$app/Contents/MacOS/catmail-gui"
cp "$repo/LICENSE-MIT" "$repo/LICENSE-APACHE" "$app/Contents/Resources/licenses/"

# Sparkle, loaded at run time (the GUI doesn't link it). Without its XPC services, which
# only a sandboxed app uses, and for arm64 alone, as the app is (ditto thins every
# universal binary it copies).
framework=$app/Contents/Frameworks/Sparkle.framework
mkdir -p "$app/Contents/Frameworks"
ditto --arch arm64 "$sparkle/Sparkle.framework" "$framework"
rm -rf "$framework/XPCServices" "$framework/Versions/B/XPCServices"
cp "$sparkle/LICENSE" "$app/Contents/Resources/licenses/LICENSE-Sparkle"

# The fixed light icon, on Apple's icon grid: the tile (16 to 496 of 512 in the source)
# takes 824 of 1024 pixels, centred, leaving the margin the system's icons have.
iconset=$out/catmail.iconset
rm -rf "$iconset"
mkdir -p "$iconset"
source_viewbox='width="512" height="512" viewBox="0 0 512 512"'
grid_viewbox='width="1024" height="1024" viewBox="-42.2524 -42.2524 596.5049 596.5049"'
icon_svg=$out/catmail-icon.svg
sed "1s/$source_viewbox/$grid_viewbox/" "$repo/crates/catmail-frontend/assets/app-icon/catmail-light.svg" \
  > "$icon_svg"
grep -qF "$grid_viewbox" "$icon_svg" || die "catmail-light.svg no longer starts with $source_viewbox"
for size in 16 32 128 256 512; do
  "$resvg" -w "$size" -h "$size" "$icon_svg" "$iconset/icon_${size}x${size}.png"
  "$resvg" -w $((size * 2)) -h $((size * 2)) "$icon_svg" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil --convert icns --output "$app/Contents/Resources/catmail.icns" "$iconset"

# Inside out, without --deep, in the order Sparkle documents: its installer, its app, the
# framework, then the app that holds them.
# Without any identity the package still works on this Mac, but its ad hoc CDHash changes
# on every build, so macOS asks for the keychain password again after each update.
if [[ -z $identity ]]; then
  echo "note: no signing identity found; using an ad hoc signature (run packaging/macos/local-signing.sh to keep keychain access across local rebuilds)" >&2
fi
sign "$framework/Versions/B/Autoupdate"
sign "$framework/Versions/B/Updater.app"
sign "$framework"
sign "$app"
check_signature "$app"
cli_dir=$out/cli/catmail-$version-$arch-macos
rm -rf "$out/cli"
mkdir -p "$cli_dir"
cp "$cli" "$cli_dir/catmail"
# The CLI's identifier is the bundle's (APP_ID in catmail-core), with `.cli`.
bundle_id=$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")
# Local builds share the app's identifier so the CLI and app can read the same private
# local keychain without an ACL prompt; release builds keep the CLI's own identifier.
if [[ $local_identity == 1 ]]; then
  sign --identifier "$bundle_id" "$cli_dir/catmail"
else
  sign --identifier "$bundle_id.cli" "$cli_dir/catmail"
fi
check_signature "$cli_dir/catmail"
cp "$repo/LICENSE-MIT" "$repo/LICENSE-APACHE" "$cli_dir/"

# The app and the CLI go to the notary together. The ticket is stapled to the app, so it
# opens offline too once copied out of the disk image; a bare executable can't hold one,
# and Gatekeeper looks the CLI's up online.
if [[ -n $notary_key ]]; then
  submission=$out/notarize
  rm -rf "$submission" "$submission.zip"
  mkdir -p "$submission"
  ditto "$app" "$submission/catmail.app"
  cp "$cli_dir/catmail" "$submission/catmail"
  ditto -c -k --keepParent "$submission" "$submission.zip"
  notarize "$submission.zip"
  rm -rf "$submission" "$submission.zip"
  xcrun stapler staple -q "$app"
fi

dmg=$out/catmail-$version-$arch.dmg
ln -s /Applications "$stage/Applications"
rm -f "$dmg"
# hdiutil now and then fails with "Resource busy" on CI machines; a retry gets through.
for attempt in 1 2 3; do
  if hdiutil create -quiet -volname catmail -srcfolder "$stage" -fs HFS+ -format ULFO \
    -ov "$dmg"; then
    break
  fi
  [[ $attempt -lt 3 ]] || die "hdiutil couldn't create the disk image"
  sleep 5
done
if [[ $local_identity == 1 ]]; then
  codesign --force --keychain "$local_keychain" --sign "$identity" "$dmg"
  check_signature "$dmg"
elif [[ -n $identity ]]; then
  codesign --force --timestamp --sign "$identity" "$dmg"
  check_signature "$dmg"
fi
if [[ -n $notary_key ]]; then
  notarize "$dmg"
  xcrun stapler staple -q "$dmg"
  xcrun stapler validate -q "$dmg"
  # What Gatekeeper decides for a downloaded disk image and the app in it.
  spctl --assess --verbose --type open --context context:primary-signature "$dmg"
  spctl --assess --verbose --type execute "$app"
fi

# The update: the app as stapled, zipped as Sparkle's docs say, and the feed, with deltas
# from the older versions. Each is worked out from the published, stapled app of both
# versions, so the app a delta makes is the full update's, byte for byte, and opens
# offline. generate_appcast signs the archives and takes the minimum macOS and the
# architecture from the app; only this version's entry is kept: Sparkle offers the newest
# one, and the older zips are only here for the deltas (generate_appcast would list each
# again, without its notes).
if [[ -n $update_key ]]; then
  updates=$out/updates
  rm -rf "$updates"
  mkdir -p "$updates"
  update=catmail-$version-$arch.app
  ditto -c -k --sequesterRsrc --keepParent "$app" "$updates/$update.zip"
  older=()
  if [[ -n $delta_from ]]; then
    for zip in "$delta_from"/catmail-*-"$arch".app.zip; do
      [[ -e $zip ]] || continue
      from=$(basename "$zip" "-$arch.app.zip")
      from=${from#catmail-}
      # Older only: a build of a version out already, or from an older branch, finds its
      # own or newer ones there.
      [[ $from != "$version" &&
        $(printf '%s\n' "$from" "$version" | sort -V | head -n 1) == "$from" ]] || continue
      cp -c "$zip" "$updates/"
      older+=("$updates/$(basename "$zip")")
    done
  fi
  if [[ -n $release_notes ]]; then
    cp "$release_notes" "$updates/$update.md"
  fi
  "$sparkle/bin/generate_appcast" --ed-key-file "$update_key" \
    --download-url-prefix "${feed_url%/*}/" --embed-release-notes --maximum-versions 1 --maximum-deltas "${#older[@]}" \
    --disable-signing-warning "$updates"
  appcast=$updates/appcast.xml
  # It only warns, and leaves the signatures out, when the key isn't the app's
  # SUPublicEDKey.
  enclosures=$(count '<enclosure ' "$appcast")
  signed=$(count '<enclosure [^>]*sparkle:edSignature="[^"]+"' "$appcast")
  [[ $enclosures -eq $signed ]] ||
    die "the appcast has unsigned archives: is CATMAIL_UPDATE_KEY the key of SUPublicEDKey?"
  # A delta is left out when it wouldn't save much (over 7/8 of the full update, silently)
  # or couldn't be made (a warning above). That version then takes the full update: no
  # reason to hold the release back, but worth seeing.
  for zip in ${older[@]+"${older[@]}"}; do
    from=$(basename "$zip" "-$arch.app.zip")
    from=${from#catmail-}
    [[ $(count "sparkle:deltaFrom=\"${from//./\\.}\"" "$appcast") -eq 1 ]] ||
      echo "warning: no delta from $from, which takes the full update" >&2
  done
  # One entry, this version's.
  [[ $(count '<item>' "$appcast") -eq 1 &&
    $(count "<sparkle:version>${version//./\\.}</sparkle:version>" "$appcast") -eq 1 ]] ||
    die "the appcast doesn't offer $version alone"
  rm -rf ${older[@]+"${older[@]}"} "$updates/$update.md" "$updates/old_updates"
fi

tarball=$out/catmail-$version-$arch-macos.tar.gz
# Without AppleDouble `._` files for extended attributes.
COPYFILE_DISABLE=1 tar -C "$out/cli" -czf "$tarball" "$(basename "$cli_dir")"
echo "$dmg"
echo "$tarball"
if [[ -n $update_key ]]; then
  find "$updates" -type f | sort
fi
