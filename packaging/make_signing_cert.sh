#!/bin/bash
# Creates a local self-signed code-signing identity "TV Cast Local Signing" in the login keychain.
# With a fixed signature, macOS keeps TV Cast's permissions (Screen Recording, Microphone,
# firewall) across rebuilds; with ad-hoc signing every build looks like a new app.
set -euo pipefail
NAME="TV Cast Local Signing"
if security find-certificate -c "$NAME" >/dev/null 2>&1; then
  echo "✓ Certificatul „$NAME” există deja."
  exit 0
fi
D=$(mktemp -d)
trap 'rm -rf "$D"' EXIT
cat > "$D/cs.cnf" <<EOF
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=$NAME
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
EOF
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -keyout "$D/k.pem" -out "$D/c.pem" -days 3650 -config "$D/cs.cnf" >/dev/null 2>&1
/usr/bin/openssl pkcs12 -export -inkey "$D/k.pem" -in "$D/c.pem" -out "$D/id.p12" -passout pass:tvcast -name "$NAME" >/dev/null 2>&1 \
  || /usr/bin/openssl pkcs12 -export -legacy -inkey "$D/k.pem" -in "$D/c.pem" -out "$D/id.p12" -passout pass:tvcast -name "$NAME"
security import "$D/id.p12" -k "$HOME/Library/Keychains/login.keychain-db" -P tvcast -T /usr/bin/codesign
# Trust it for code signing only (macOS asks for your password once).
security add-trusted-cert -r trustRoot -p codeSign -k "$HOME/Library/Keychains/login.keychain-db" "$D/c.pem"
echo "✓ Am creat „$NAME”. Rulează acum ./install.sh"
