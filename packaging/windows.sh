#!/usr/bin/env bash
# Build Windows artifacts: portable zip and/or NSIS installer.
#
#   packaging/windows.sh [portable|installer|all] [--no-build]
#
# Cross-compiles by default (NEOTERM_WIN_TARGET defaults to x86_64-pc-windows-gnu,
# needs `x86_64-w64-mingw32-gcc`); pass --no-build on Windows to package an
# existing `target/<triple>/release/neoterm.exe`. Installer needs `makensis`
# (NSIS 3). Work happens in `packaging/build/`, output in `dist/`.
set -euo pipefail

TARGET="${1:-all}"
NO_BUILD="${2:-}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG="$ROOT/packaging"
BUILD="$PKG/build/windows"
DIST="$ROOT/dist"

BIN_NAME="neoterm"
TRIPLE="${NEOTERM_WIN_TARGET:-x86_64-pc-windows-gnu}"
ARCH_LABEL="win64"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
[ -n "$VERSION" ] || { echo "tak bisa baca versi dari Cargo.toml" >&2; exit 1; }
VERSIONQUAD="$VERSION.0"
if [ "$(printf '%s' "$VERSION" | tr -cd '.' | wc -c)" = 3 ]; then
    VERSIONQUAD="$VERSION"
fi

if [ "$NO_BUILD" != "--no-build" ]; then
    cargo build --release --locked --target "$TRIPLE" --manifest-path "$ROOT/Cargo.toml"
fi
EXE="$ROOT/target/$TRIPLE/release/$BIN_NAME.exe"
[ -f "$EXE" ] || { echo "exe hilang: $EXE (jalankan tanpa --no-build)" >&2; exit 1; }

rm -rf "$BUILD"
mkdir -p "$BUILD"
STAGED="$BUILD/$BIN_NAME.exe"
cp "$EXE" "$STAGED"
for strip in x86_64-w64-mingw32-strip llvm-strip strip; do
    command -v "$strip" >/dev/null 2>&1 || continue
    if "$strip" --strip-all "$STAGED" 2>/dev/null; then break; fi
done

# --- verify: no runtime DLLs beyond what Windows ships ---------------------
check_imports() {
    local objdump="x86_64-w64-mingw32-objdump"
    command -v "$objdump" >/dev/null 2>&1 || objdump="objdump"
    local dlls
    dlls="$("$objdump" -p "$STAGED" | awk '/DLL Name/ {print tolower($3)}' | sort -u)"
    echo "  dll: $(echo $dlls)"
    if echo "$dlls" | grep -Eq 'libgcc|libstdc|libwinpthread|vcruntime|msvcp'; then
        echo "  exe masih butuh DLL runtime di luar Windows" >&2
        exit 1
    fi
    if [ -n "${WINELOADER:-}" ]; then
        local got
        got="$("$WINELOADER" "$STAGED" --version 2>/dev/null | tr -d '\r')"
        [ "$got" = "$BIN_NAME $VERSION" ] || { echo "  wine: --version menghasilkan '$got'" >&2; exit 1; }
        echo "  wine ok: $got"
    fi
}

build_portable() {
    local dir="$BUILD/portable/$BIN_NAME-$VERSION"
    mkdir -p "$dir"
    cp "$STAGED" "$dir/$BIN_NAME.exe"
    cp "$PKG/neoterm.ico" "$dir/neoterm.ico"
    cp "$ROOT/LICENSE" "$dir/LICENSE.txt"
    cp "$ROOT/README.md" "$dir/README.md"
    mkdir -p "$DIST"
    (cd "$BUILD/portable" && zip -qr9 "$DIST/${BIN_NAME}_${VERSION}_${ARCH_LABEL}.zip" "$BIN_NAME-$VERSION")
    echo "portable: $DIST/${BIN_NAME}_${VERSION}_${ARCH_LABEL}.zip"
}

build_installer() {
    command -v makensis >/dev/null 2>&1 || {
        echo "makensis tidak ada (pasang paket nsis)" >&2
        exit 1
    }
    if [ -z "${NSISDIR:-}" ] && [ ! -d /usr/share/nsis ]; then
        local guess
        guess="$(cd "$(dirname "$(command -v makensis)")/../share/nsis" 2>/dev/null && pwd || true)"
        if [ -n "$guess" ]; then export NSISDIR="$guess"; fi
    fi
    local size_kb
    size_kb="$((($(stat -c %s "$STAGED") + 1023) / 1024))"
    mkdir -p "$DIST"
    makensis -V2 -NOCD \
        -DVERSION="$VERSION" -DVERSIONQUAD="$VERSIONQUAD" -DESTSIZE="$size_kb" \
        -DOUTFILE="$DIST/${BIN_NAME}_${VERSION}_${ARCH_LABEL}_setup.exe" \
        "$PKG/windows.nsi"
    echo "installer: $DIST/${BIN_NAME}_${VERSION}_${ARCH_LABEL}_setup.exe"
}

case "$TARGET" in
    portable) build_portable ;;
    installer) build_installer ;;
    all) build_portable; build_installer ;;
    *) echo "usage: packaging/windows.sh portable|installer|all [--no-build]" >&2; exit 2 ;;
esac
check_imports
