#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"
CERTS_DIR="$PROJECT_ROOT/certs"

if ! command -v mkcert >/dev/null 2>&1; then
  echo "Error: mkcert is not installed." >&2
  echo "  macOS : brew install mkcert" >&2
  echo "  Linux : see https://github.com/FiloSottile/mkcert" >&2
  exit 1
fi

mkdir -p "$CERTS_DIR"

HOSTS=("localhost" "127.0.0.1" "::1")
if command -v ip >/dev/null 2>&1; then
  while read -r ip; do
    [[ -n "$ip" ]] && HOSTS+=("$ip")
  done < <(ip -4 -o addr show scope global | awk '{print $4}' | cut -d/ -f1)
elif command -v ifconfig >/dev/null 2>&1; then
  while read -r ip; do
    [[ -n "$ip" && "$ip" != "127.0.0.1" ]] && HOSTS+=("$ip")
  done < <(ifconfig | awk '/inet / {print $2}')
fi

echo "Installing local mkcert root CA on this PC..."
mkcert -install

echo "Generating TLS certificate for: ${HOSTS[*]}"
mkcert -cert-file "$CERTS_DIR/cert.pem" -key-file "$CERTS_DIR/key.pem" "${HOSTS[@]}"

CA_ROOT="$(mkcert -CAROOT)"
echo ""
echo "Done! Certificates saved to:"
echo "  Cert: $CERTS_DIR/cert.pem"
echo "  Key : $CERTS_DIR/key.pem"
echo ""
echo "Copy this root CA certificate to your Android tablet and install it as a CA certificate:"
echo "  $CA_ROOT/rootCA.pem"
echo "  (Tip: rename a copy to rootCA.crt if Android's installer prefers .crt)"
