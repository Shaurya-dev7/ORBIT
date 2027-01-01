#!/usr/bin/env sh
set -eu

ORBIT_VERSION="${ORBIT_VERSION:-latest}"
ORBIT_INSTALL_DIR="${ORBIT_INSTALL_DIR:-$HOME/.local/bin}"
DRY_RUN=0

for arg in "$@"; do
  case "$arg" in
    --help|-h)
      echo "Usage: install.sh [--dry-run] [--help]"
      echo "Env: ORBIT_VERSION (default: latest), ORBIT_INSTALL_DIR (default: \$HOME/.local/bin)"
      exit 0
      ;;
    --dry-run)
      DRY_RUN=1
      ;;
  esac
done

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64) ARCH="x86_64" ;;
  arm64|aarch64) ARCH="aarch64" ;;
  *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;;
esac

ARCHIVE="orbit-${OS}-${ARCH}.tar.gz"
if [ "$ORBIT_VERSION" = "latest" ]; then
  BASE_URL="https://github.com/Shaurya-dev7/ORBIT/releases/latest/download"
else
  BASE_URL="https://github.com/Shaurya-dev7/ORBIT/releases/download/${ORBIT_VERSION}"
fi

echo "ORBIT installer: ${BASE_URL}/${ARCHIVE} -> ${ORBIT_INSTALL_DIR}"
if [ "$DRY_RUN" -eq 1 ]; then
  echo "Dry run complete (no files downloaded)."
  exit 0
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS" -o "${TMP_DIR}/SHA256SUMS"

(
  cd "$TMP_DIR"
  if command -v sha256sum >/dev/null 2>&1; then
    grep " ${ARCHIVE}$" SHA256SUMS | sha256sum -c -
  elif command -v shasum >/dev/null 2>&1; then
    EXPECTED="$(grep " ${ARCHIVE}$" SHA256SUMS | awk '{print $1}')"
    ACTUAL="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
    if [ -z "$EXPECTED" ] || [ "$EXPECTED" != "$ACTUAL" ]; then
      echo "SHA-256 verification failed for ${ARCHIVE}" >&2
      exit 1
    fi
  else
    echo "Error: sha256sum or shasum is required for mandatory SHA-256 verification" >&2
    exit 1
  fi
)

mkdir -p "$ORBIT_INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$ORBIT_INSTALL_DIR"
echo "Installed ORBIT to ${ORBIT_INSTALL_DIR}. Try: orbit guide quickstart"
