#!/usr/bin/env bash
# Creates a persistent self-signed code-signing identity for local macOS builds.
#
# Ad hoc signatures change their designated requirement (the CDHash) on every rebuild,
# so macOS asks for the keychain password again for every account after each update.
# Signing local builds with this identity keeps the code requirement stable across
# rebuilds. Login-keychain items still get a partition ID derived from the CDHash for a
# self-signed certificate without a team ID, so build-dmg.sh stores local passwords in
# a private keychain outside ~/Library/Keychains (see docs/architecture/packaging.md).
# build-dmg.sh picks this identity up automatically when it exists; CI and release
# builds keep using CATMAIL_SIGN_IDENTITY and never touch it.
set -euo pipefail

dir=${CATMAIL_LOCAL_SIGNING_DIR:-"$HOME/Library/Application Support/Catmail-Local-Signing"}
keychain=$dir/catmail-signing.keychain-db
password_file=$dir/keychain-password
name="Catmail Local Signing"

umask 077
mkdir -p "$dir"
chmod 700 "$dir"

if [[ -f $keychain && -f $password_file ]]; then
  password=$(<"$password_file")
  security unlock-keychain -p "$password" "$keychain" >/dev/null
  if security find-identity -p codesigning "$keychain" 2>/dev/null | grep -q "\"$name\""; then
    echo "Local signing identity already exists: $keychain"
    exit 0
  fi
else
  password=$(openssl rand -hex 24)
  printf '%s\n' "$password" > "$password_file"
  chmod 600 "$password_file"
  security create-keychain -p "$password" "$keychain"
fi

security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$password" "$keychain" >/dev/null

tmp=$(mktemp -d "${TMPDIR:-/tmp}/catmail-signing.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/openssl.cnf" <<'CNF'
[ req ]
distinguished_name = dn
x509_extensions = ext
prompt = no
[ dn ]
CN = Catmail Local Signing
O = Catmail Local
[ ext ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
CNF
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$tmp/key.pem" -out "$tmp/cert.pem" \
  -days 3650 -config "$tmp/openssl.cnf"
# OpenSSL 3/4 needs -legacy for a PKCS#12 that macOS `security import` accepts; LibreSSL
# (the openssl macOS ships) rejects the flag and already writes the legacy algorithms.
if openssl pkcs12 -help 2>&1 | grep -q -- '-legacy'; then
  openssl pkcs12 -export -legacy -out "$tmp/id.p12" -inkey "$tmp/key.pem" -in "$tmp/cert.pem" \
    -passout pass:catmail-local
else
  openssl pkcs12 -export -out "$tmp/id.p12" -inkey "$tmp/key.pem" -in "$tmp/cert.pem" \
    -passout pass:catmail-local
fi
security import "$tmp/id.p12" -k "$keychain" -P catmail-local -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null 2>&1 || true
security find-identity -p codesigning "$keychain" | grep -q "\"$name\""
echo "Created local signing identity \"$name\" in $keychain"
