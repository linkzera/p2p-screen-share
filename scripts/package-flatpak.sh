#!/usr/bin/env bash
# Gera o bundle Flatpak (.flatpak) do cliente Rust a partir do binário release.
# Requer flatpak, flatpak-builder e o runtime org.freedesktop.Platform//25.08.
set -euo pipefail
umask 022

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG_DIR="${ROOT_DIR}/packaging/linux"
FLATPAK_DIR="${ROOT_DIR}/packaging/flatpak"
VERSION=""
BINARY="${SALINHA_BINARY:-${ROOT_DIR}/rust/target/release/salinha-desktop}"
OUT_DIR="${ROOT_DIR}/release-linux"

usage() {
  cat <<'EOF'
Uso: scripts/package-flatpak.sh [--out DIR] [--binary PATH] [--version X]

Requer o binário release já compilado e flatpak-builder instalado.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      OUT_DIR="$2"
      shift 2
      ;;
    --binary)
      BINARY="$2"
      shift 2
      ;;
    --version)
      VERSION="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Opção desconhecida: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

# Só exige node quando --version não foi informado.
if [[ -z "${VERSION}" ]]; then
  VERSION="$(node -p "require('${ROOT_DIR}/package.json').version")"
fi

if [[ ! -x "${BINARY}" ]]; then
  echo "Binário não encontrado ou sem permissão de execução: ${BINARY}" >&2
  echo "Compile antes com: (cd rust && cargo build --release --locked -p salinha-desktop)" >&2
  exit 1
fi

for command_name in flatpak flatpak-builder; do
  if ! command -v "${command_name}" >/dev/null 2>&1; then
    echo "${command_name} não encontrado; instale flatpak e flatpak-builder." >&2
    exit 1
  fi
done

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "${PKG_DIR}/com.salinha.p2p.desktop"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT
mkdir -p "${OUT_DIR}"

cp "${FLATPAK_DIR}/com.salinha.p2p.yml" "${WORK_DIR}/"
cp "${BINARY}" "${WORK_DIR}/salinha-desktop"
cp "${PKG_DIR}/com.salinha.p2p.desktop" "${WORK_DIR}/"
cp "${PKG_DIR}/com.salinha.p2p.metainfo.xml" "${WORK_DIR}/"
cp "${PKG_DIR}/com.salinha.p2p.svg" "${WORK_DIR}/"
cp "${PKG_DIR}/com.salinha.p2p-256.png" "${WORK_DIR}/"

flatpak-builder \
  --user \
  --disable-rofiles-fuse \
  --force-clean \
  --default-branch=stable \
  --state-dir "${WORK_DIR}/state" \
  --repo "${WORK_DIR}/repo" \
  "${WORK_DIR}/build" \
  "${WORK_DIR}/com.salinha.p2p.yml"

flatpak build-bundle \
  --arch=x86_64 \
  --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
  "${WORK_DIR}/repo" \
  "${OUT_DIR}/Salinha-P2P-${VERSION}-linux-x86_64.flatpak" \
  com.salinha.p2p \
  stable

ls -lh "${OUT_DIR}/Salinha-P2P-${VERSION}-linux-x86_64.flatpak"
