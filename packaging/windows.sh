#!/usr/bin/env bash
# Build Windows artifacts: portable zip and/or NSIS installer.
#
#   packaging/windows.sh [portable|installer|all] [--no-build]
#
# Cross-compiles by default (NEOTERM_WIN_TARGET defaults to x86_64-pc-windows-gnu,
# needs `x86_64-w64-mingw32-gcc`); pass --no-build on Windows to package an
# existing `target/<triple>/release/neoterm.exe`. Installer needs `makensis`
# (NSIS 3). Work happens in `packaging/build/`, output in `dist/`.
#
# Unsigned output is blocked by Windows 11 Smart App Control: either the user
# turns Smart App Control off, or the build is signed (below).
#
# Authenticode signing (what Windows Smart App Control requires, needs a public
# CA certificate — self-signed does not help):
#   NEOTERM_SIGN_CERT=neoterm.pfx NEOTERM_SIGN_PASSWORD=... packaging/windows.sh all
#   NEOTERM_SIGN_CMD='jsign --keystore ... "$1"' packaging/windows.sh all
# Tools: signtool (Windows), osslsigncode (Linux/macOS); NEOTERM_SIGN_TIMESTAMP
# overrides the RFC 3161 URL (default DigiCert).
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

SIGN_TIMESTAMP="${NEOTERM_SIGN_TIMESTAMP:-http://timestamp.digicert.com}"

signing_enabled() {
    [ -n "${NEOTERM_SIGN_CMD:-}" ] || [ -n "${NEOTERM_SIGN_CERT:-}" ]
}

sign_file() {
    local file="$1"
    signing_enabled || return 0
    if [ -n "${NEOTERM_SIGN_CMD:-}" ]; then
        sh -c "$NEOTERM_SIGN_CMD" sign "$file"
    elif command -v signtool >/dev/null 2>&1; then
        signtool sign /fd sha256 /tr "$SIGN_TIMESTAMP" /td sha256 \
            /f "$NEOTERM_SIGN_CERT" /p "${NEOTERM_SIGN_PASSWORD:-}" "$file"
    elif command -v osslsigncode >/dev/null 2>&1; then
        osslsigncode sign -pkcs12 "$NEOTERM_SIGN_CERT" -pass "${NEOTERM_SIGN_PASSWORD:-}" \
            -n "$BIN_NAME" -h sha256 -ts "$SIGN_TIMESTAMP" -in "$file" -out "$file.signed"
        mv "$file.signed" "$file"
    else
        echo "NEOTERM_SIGN_CERT butuh signtool atau osslsigncode" >&2
        exit 1
    fi
    echo "  signed: $file"
}

# NSIS calls back in here for the generated uninstaller.
if [ "$TARGET" = "sign" ]; then
    sign_file "$2"
    exit 0
fi

if signing_enabled; then
    if [ -z "${NEOTERM_SIGN_CMD:-}" ] \
        && ! command -v signtool >/dev/null 2>&1 \
        && ! command -v osslsigncode >/dev/null 2>&1; then
        echo "NEOTERM_SIGN_CERT butuh signtool atau osslsigncode" >&2
        exit 1
    fi
else
    echo "unsigned: Smart App Control memblokir exe tanpa tanda tangan CA publik" >&2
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
sign_file "$STAGED"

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
    local out="$DIST/${BIN_NAME}_${VERSION}_${ARCH_LABEL}_setup.exe"
    local sign_args=()
    if signing_enabled; then
        local shim="$BUILD/sign-uninst.sh"
        printf '#!/bin/sh\nexec bash "%s" sign "$1"\n' "$ROOT/packaging/windows.sh" > "$shim"
        sign_args=(-DSIGN_UNINST="sh \"$shim\" \"%1\"")
    fi
    mkdir -p "$DIST"
    makensis -V2 -NOCD \
        -DVERSION="$VERSION" -DVERSIONQUAD="$VERSIONQUAD" -DESTSIZE="$size_kb" \
        -DOUTFILE="$out" "${sign_args[@]}" "$PKG/windows.nsi"
    sign_file "$out"
    echo "installer: $out"
}

case "$TARGET" in
    portable) build_portable ;;
    installer) build_installer ;;
    all) build_portable; build_installer ;;
    *) echo "usage: packaging/windows.sh portable|installer|all [--no-build]" >&2; exit 2 ;;
esac
check_imports
