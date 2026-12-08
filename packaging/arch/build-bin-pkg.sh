#!/usr/bin/env bash
# Build release binaries, create the zensmu-bin Arch package (.pkg.tar.zst),
# and optionally publish it to a local pacman repository (`--publish <repo-dir> [db-file]`).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PKGVER="${PKGVER:-0.2.0}"
PKGREL="${PKGREL:-1}"
TARGET_TRIPLE="x86_64-unknown-linux-gnu"
STAGE_NAME="zensmu-v${PKGVER}-${TARGET_TRIPLE}"

cd "${REPO_ROOT}"

echo "==> Running workspace tests"
cargo test --workspace

echo "==> Building release binaries"
cargo build --release --workspace

TMPDIR="$(mktemp -d)"
trap 'rm -rf "${TMPDIR}"' EXIT

STAGE="${TMPDIR}/${STAGE_NAME}"
mkdir -p "${STAGE}/packaging/systemd" "${STAGE}/packaging/polkit"
cp "target/release/zensmu" "${STAGE}/zensmu"
cp "target/release/zensmu-gui" "${STAGE}/zensmu-gui"
cp "packaging/systemd/zensmu-apply.service" "${STAGE}/packaging/systemd/"
cp "packaging/systemd/zensmu-record.service" "${STAGE}/packaging/systemd/"
cp "packaging/systemd/zensmu-resume" "${STAGE}/packaging/systemd/"
cp "packaging/polkit/org.zensmu.policy" "${STAGE}/packaging/polkit/"
cp "README.md" "LICENSE" "${STAGE}/"

TARBALL="${TMPDIR}/zensmu-bin-${PKGVER}-x86_64.tar.gz"
tar -C "${TMPDIR}" -czf "${TARBALL}" "${STAGE_NAME}"

BUILD_DIR="${TMPDIR}/pkgbuild"
mkdir -p "${BUILD_DIR}"
cp "packaging/arch/zensmu-bin/PKGBUILD" "${BUILD_DIR}/PKGBUILD"
cp "${TARBALL}" "${BUILD_DIR}/"

# Point local PKGBUILD build at the freshly built local tarball
sed -i "s|^source=.*|source=(\"zensmu-bin-\${pkgver}-x86_64.tar.gz\")|" "${BUILD_DIR}/PKGBUILD"
sed -i "s|^sha256sums=.*|sha256sums=('SKIP')|" "${BUILD_DIR}/PKGBUILD"
sed -i "s|^pkgver=.*|pkgver=${PKGVER}|" "${BUILD_DIR}/PKGBUILD"
sed -i "s|^pkgrel=.*|pkgrel=${PKGREL}|" "${BUILD_DIR}/PKGBUILD"

echo "==> Running makepkg"
(cd "${BUILD_DIR}" && makepkg -f --noconfirm)

PKG_FILE="$(find "${BUILD_DIR}" -maxdepth 1 -name 'zensmu-bin-*.pkg.tar.zst' | head -n 1)"
OUT_DIR="${REPO_ROOT}/dist"
mkdir -p "${OUT_DIR}"
cp "${PKG_FILE}" "${OUT_DIR}/"
FINAL_PKG="${OUT_DIR}/$(basename "${PKG_FILE}")"
echo "==> Built package: ${FINAL_PKG}"

if [[ "${1:-}" == "--publish" ]]; then
    REPO_DIR="${2:-${PACMAN_REPO_DIR:-}}"
    if [[ -z "${REPO_DIR}" ]]; then
        echo "error: --publish requires <repo-dir> (or PACMAN_REPO_DIR)" >&2
        exit 2
    fi
    DEFAULT_DB="$(basename "${REPO_DIR}").db.tar.gz"
    DB_NAME="${3:-${PACMAN_REPO_DB:-${DEFAULT_DB}}}"
    echo "==> Publishing $(basename "${FINAL_PKG}") to ${REPO_DIR} (${DB_NAME})"
    sudo install -Dm644 -o root -g http "${FINAL_PKG}" "${REPO_DIR}/$(basename "${FINAL_PKG}")"
    sudo repo-add -R "${REPO_DIR}/${DB_NAME}" "${REPO_DIR}/$(basename "${FINAL_PKG}")"
    # Dereference .db / .files symlinks created by repo-add into regular files
    # so static HTTP file servers that reject symlinks serve them cleanly.
    DB_BASE="${DB_NAME%.db.tar.gz}"
    sudo rm -f "${REPO_DIR}/${DB_BASE}.db" "${REPO_DIR}/${DB_BASE}.files"
    sudo install -Dm644 -o root -g http "${REPO_DIR}/${DB_BASE}.db.tar.gz" "${REPO_DIR}/${DB_BASE}.db"
    sudo install -Dm644 -o root -g http "${REPO_DIR}/${DB_BASE}.files.tar.gz" "${REPO_DIR}/${DB_BASE}.files"
    echo "==> Published successfully to ${REPO_DIR}"
fi
