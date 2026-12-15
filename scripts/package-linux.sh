#!/usr/bin/env bash
# Gera os pacotes Linux (AppImage e .deb) do cliente Rust a partir do binário
# já compilado em rust/target/release/salinha-desktop.
set -euo pipefail
umask 022

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG_DIR="${ROOT_DIR}/packaging/linux"
VERSION=""
BINARY="${SALINHA_BINARY:-${ROOT_DIR}/rust/target/release/salinha-desktop}"
OUT_DIR="${ROOT_DIR}/release-linux"

APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage"

FORMATS=()

usage() {
  cat <<'EOF'
Uso: scripts/package-linux.sh [--appimage] [--deb] [--all] [--out DIR] [--binary PATH] [--version X]

Sem flags de formato, gera AppImage e .deb. Requer o binário release já compilado.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --appimage)
      FORMATS+=(appimage)
      shift
      ;;
    --deb)
      FORMATS+=(deb)
      shift
      ;;
    --all)
      FORMATS=(appimage deb)
      shift
      ;;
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

if [[ ${#FORMATS[@]} -eq 0 ]]; then
  FORMATS=(appimage deb)
fi

if [[ ! -x "${BINARY}" ]]; then
  echo "Binário não encontrado ou sem permissão de execução: ${BINARY}" >&2
  echo "Compile antes com: (cd rust && cargo build --release --locked -p salinha-desktop)" >&2
  exit 1
fi

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "${PKG_DIR}/com.salinha.p2p.desktop"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT
mkdir -p "${OUT_DIR}"

install_common_files() {
  local root="$1"
  install -Dm644 "${PKG_DIR}/com.salinha.p2p.desktop" "${root}/usr/share/applications/com.salinha.p2p.desktop"
  install -Dm644 "${PKG_DIR}/com.salinha.p2p.metainfo.xml" "${root}/usr/share/metainfo/com.salinha.p2p.metainfo.xml"
  install -Dm644 "${PKG_DIR}/com.salinha.p2p.svg" "${root}/usr/share/icons/hicolor/scalable/apps/com.salinha.p2p.svg"
  install -Dm644 "${PKG_DIR}/com.salinha.p2p-256.png" "${root}/usr/share/icons/hicolor/256x256/apps/com.salinha.p2p.png"
}

build_appimage() {
  local appdir="${WORK_DIR}/AppDir"
  install -Dm755 "${BINARY}" "${appdir}/usr/bin/salinha-p2p"
  install_common_files "${appdir}"
  cp "${PKG_DIR}/com.salinha.p2p.desktop" "${appdir}/com.salinha.p2p.desktop"
  cp "${PKG_DIR}/com.salinha.p2p.svg" "${appdir}/com.salinha.p2p.svg"
  ln -s com.salinha.p2p.svg "${appdir}/.DirIcon"
  ln -s usr/bin/salinha-p2p "${appdir}/AppRun"

  local tool="${APPIMAGETOOL:-}"
  if [[ -z "${tool}" ]]; then
    tool="${XDG_CACHE_HOME:-${HOME}/.cache}/salinha-p2p-tools/appimagetool-${APPIMAGETOOL_VERSION}-x86_64.AppImage"
    if [[ ! -x "${tool}" ]]; then
      mkdir -p "$(dirname "${tool}")"
      curl -fsSL --retry 3 -o "${tool}.tmp" "${APPIMAGETOOL_URL}"
      echo "${APPIMAGETOOL_SHA256}  ${tool}.tmp" | sha256sum -c -
      chmod +x "${tool}.tmp"
      mv -f "${tool}.tmp" "${tool}"
    fi
  elif [[ ! -x "${tool}" ]]; then
    echo "APPIMAGETOOL inválido (não executável): ${tool}" >&2
    return 1
  fi

  local output="${OUT_DIR}/Salinha-P2P-${VERSION}-linux-x86_64.AppImage"
  rm -f "${output}"
  ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "${tool}" --no-appstream "${appdir}" "${output}"
  chmod +x "${output}"
}

build_deb() {
  if ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "dpkg-deb não encontrado; instale dpkg (ou use --appimage)." >&2
    return 1
  fi

  local root="${WORK_DIR}/deb-root"
  install -Dm755 "${BINARY}" "${root}/usr/bin/salinha-p2p"
  install_common_files "${root}"
  install -Dm644 "${ROOT_DIR}/LICENSE" "${root}/usr/share/doc/salinha-p2p/copyright"
  chmod 755 "${root}/usr/bin/salinha-p2p"

  local installed_size
  installed_size="$(du -sk "${root}" | cut -f1)"
  mkdir -p "${root}/DEBIAN"
  cat > "${root}/DEBIAN/control" <<EOF
Package: salinha-p2p
Version: ${VERSION}
Section: net
Priority: optional
Architecture: amd64
Maintainer: Salinha P2P <noreply@users.noreply.github.com>
Installed-Size: ${installed_size}
Depends: libc6, libgcc-s1, libstdc++6, libasound2t64 | libasound2, libgstreamer1.0-0, libgstreamer-plugins-base1.0-0, gstreamer1.0-plugins-base, gstreamer1.0-pipewire, libx11-6, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libgl1, libegl1, libvulkan1, xdg-desktop-portal
Recommends: xdg-desktop-portal-gtk | xdg-desktop-portal-kde | xdg-desktop-portal-hyprland
Description: Salinha P2P - transmissao de tela e audio P2P
 Cliente desktop nativo em Rust para transmissao de tela e audio via WebRTC,
 com captura de tela pelo portal XDG Desktop Portal ScreenCast e PipeWire no Linux.
EOF

  local output="${OUT_DIR}/Salinha-P2P-${VERSION}-linux-amd64.deb"
  rm -f "${output}"
  dpkg-deb --root-owner-group --build "${root}" "${output}"
}

for format in "${FORMATS[@]}"; do
  case "${format}" in
    appimage) build_appimage ;;
    deb) build_deb ;;
  esac
done

ls -lh "${OUT_DIR}"/*"${VERSION}"*
