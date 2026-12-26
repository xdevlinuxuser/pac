#!/usr/bin/env sh
# One-line installer for `pac`:
#   curl -fsSL https://raw.githubusercontent.com/xdevlinuxuser/pac/main/install.sh | sh
set -eu

REPO="xdevlinuxuser/pac"
BIN="pac"
INSTALL_DIR="${PAC_INSTALL_DIR:-}"

detect_os() {
    case "$(uname -s 2>/dev/null)" in
        Linux*)  echo "linux" ;;
        Darwin*) echo "macos" ;;
        MINGW*|MSYS*|CYGWIN*) echo "windows" ;;
        *) echo "unknown" ;;
    esac
}

detect_arch() {
    case "$(uname -m 2>/dev/null)" in
        x86_64|amd64) echo "x86_64" ;;
        aarch64|arm64) echo "aarch64" ;;
        *) echo "unknown" ;;
    esac
}

OS="$(detect_os)"
ARCH="$(detect_arch)"

# Show which release we are about to install (falls back to "latest" when the
# GitHub API is unavailable, e.g. rate-limited or offline).
VERSION="latest"
if command -v curl >/dev/null 2>&1; then
    VERSION="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null | grep -m1 '"tag_name"' | sed -E 's/.*"tag_name"[[:space:]]*:[[:space:]]*"([^"]*)".*/\1/' || true)"
elif command -v wget >/dev/null 2>&1; then
    VERSION="$(wget -qO- "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null | grep -m1 '"tag_name"' | sed -E 's/.*"tag_name"[[:space:]]*:[[:space:]]*"([^"]*)".*/\1/' || true)"
fi
[ -n "${VERSION:-}" ] || VERSION="latest"

if [ -z "$INSTALL_DIR" ]; then
    if [ "$(id -u 2>/dev/null || echo 1000)" = "0" ]; then
        INSTALL_DIR="/usr/local/bin"
    elif [ "$OS" = "windows" ]; then
        INSTALL_DIR="${LOCALAPPDATA:-$HOME}/pac/bin"
    else
        INSTALL_DIR="$HOME/.local/bin"
    fi
fi

mkdir -p "$INSTALL_DIR"

ASSET="${BIN}-${OS}-${ARCH}"
URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"

echo "[pac] Installing ${BIN} ${VERSION} (${OS}/${ARCH}) to ${INSTALL_DIR}"
if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$URL" -o "${INSTALL_DIR}/${BIN}" 2>/dev/null || DOWNLOAD_FAILED=1
elif command -v wget >/dev/null 2>&1; then
    wget -qO "${INSTALL_DIR}/${BIN}" "$URL" 2>/dev/null || DOWNLOAD_FAILED=1
else
    echo "[pac] curl or wget is required" >&2
    exit 1
fi

if [ "${DOWNLOAD_FAILED:-0}" = "1" ] || [ ! -s "${INSTALL_DIR}/${BIN}" ]; then
    echo "[pac] No prebuilt binary for ${OS}/${ARCH}; falling back to cargo build from source."
    if ! command -v cargo >/dev/null 2>&1; then
        echo "[pac] cargo is required to build from source. Install Rust from https://rustup.rs" >&2
        exit 1
    fi
    tmpdir="$(mktemp -d)"
    git clone --depth 1 "https://github.com/${REPO}.git" "$tmpdir/pac" >/dev/null 2>&1
    (cd "$tmpdir/pac" && cargo build --release)
    cp "$tmpdir/pac/target/release/${BIN}" "${INSTALL_DIR}/${BIN}"
    rm -rf "$tmpdir"
fi

chmod +x "${INSTALL_DIR}/${BIN}" 2>/dev/null || true

# Ensure INSTALL_DIR is on PATH for this session
case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *) export PATH="${INSTALL_DIR}:${PATH}" ;;
esac

if "$INSTALL_DIR/${BIN}" --version >/dev/null 2>&1; then
    echo "[pac] Installed ${BIN} $("$INSTALL_DIR/${BIN}" --version) at ${INSTALL_DIR}/${BIN}"
else
    echo "[pac] Installed ${INSTALL_DIR}/${BIN}"
fi
echo "[pac] Running pac setup to install aliases + completion..."

if [ "$OS" = "windows" ]; then
    "${INSTALL_DIR}/${BIN}" setup
else
    "${INSTALL_DIR}/${BIN}" setup
fi

echo
echo "[pac] Done. Reload your shell (source ~/.bashrc / .zshrc / config.fish) or open a new terminal."
echo "[pac] Try: pac status"
