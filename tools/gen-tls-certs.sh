#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TLS_DIR="$ROOT_DIR/keys/tls"
LAN_IP="${1:-192.168.1.234}"

umask 077
mkdir -p "$TLS_DIR"

# 1. Generate Root CA once (preserve existing CA so trusted devices stay trusted)
if [[ ! -f "$TLS_DIR/ca.key.pem" || ! -f "$TLS_DIR/ca.crt" ]]; then
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$TLS_DIR/ca.key.pem"
  openssl req -x509 -new -key "$TLS_DIR/ca.key.pem" -sha256 -days 3650 \
    -subj "/CN=MyLamp Local Root CA/O=MyLamp" \
    -addext "basicConstraints=critical,CA:TRUE,pathlen:0" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -addext "subjectKeyIdentifier=hash" \
    -out "$TLS_DIR/ca.crt"
fi

openssl x509 -in "$TLS_DIR/ca.crt" -outform DER -out "$TLS_DIR/ca.crt.der"

# 2. Generate ESP32-C3 leaf server key (PKCS#8 PEM + DER and SEC1 DER)
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$TLS_DIR/server.key.pem"
openssl pkcs8 -topk8 -nocrypt -in "$TLS_DIR/server.key.pem" -outform DER -out "$TLS_DIR/server.key.pk8.der"
openssl ec -in "$TLS_DIR/server.key.pem" -outform DER -out "$TLS_DIR/server.key.sec1.der" 2>/dev/null
# Extract exact 32-byte raw P-256 private scalar from SEC1 DER (offset 7, length 32)
dd if="$TLS_DIR/server.key.sec1.der" of="$TLS_DIR/server.key.raw" bs=1 skip=7 count=32 status=none

# 3. Generate CSR and sign leaf certificate (365 days, SAN = mylamp.local + LAN IP + AP IP)
openssl req -new -key "$TLS_DIR/server.key.pem" \
  -subj "/CN=mylamp.local/O=MyLamp" \
  -out "$TLS_DIR/server.csr.pem"

cat > "$TLS_DIR/server.ext" <<EOF
authorityKeyIdentifier=keyid,issuer
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
subjectAltName=DNS:mylamp.local,IP:${LAN_IP},IP:192.168.4.1
EOF

openssl x509 -req -in "$TLS_DIR/server.csr.pem" \
  -CA "$TLS_DIR/ca.crt" -CAkey "$TLS_DIR/ca.key.pem" -CAcreateserial \
  -days 365 -sha256 -extfile "$TLS_DIR/server.ext" \
  -out "$TLS_DIR/server.crt.pem"

openssl x509 -in "$TLS_DIR/server.crt.pem" -outform DER -out "$TLS_DIR/server.crt.der"
openssl verify -CAfile "$TLS_DIR/ca.crt" "$TLS_DIR/server.crt.pem"

chmod 644 "$TLS_DIR/ca.crt" "$TLS_DIR/ca.crt.der"
ls -lh "$TLS_DIR/ca.crt" "$TLS_DIR/server.crt.der" "$TLS_DIR/server.key.pk8.der" "$TLS_DIR/server.key.sec1.der"
