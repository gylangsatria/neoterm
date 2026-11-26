#!/usr/bin/env bash
# Build Linux packages: .deb (dpkg-deb) and/or .AppImage (appimagetool).
#
#   packaging/package.sh deb|appimage|all [--no-build]
#
# Work happens in `packaging/build/`, output in `dist/`, no sudo needed.
set -euo pipefail

TARGET="${1:-all}"
NO_BUILD="${2:-}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG="$ROOT/packaging"
BUILD="$PKG/build"
DIST="$ROOT/dist"
CACHE="$PKG/.cache"

APPID="io.github.neoterm.NeoTerm"
BIN_NAME="neoterm"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
ARCH="$(dpkg --print-architecture)"
DEB_ARCH="$ARCH"
APPIMAGE_ARCH="x86_64"
[ "$ARCH" = "arm64" ] && APPIMAGE_ARCH="aarch64"

[ -n "$VERSION" ] || { echo "tak bisa baca versi dari Cargo.toml" >&2; exit 1; }

# --- build ---------------------------------------------------------------
if [ "$NO_BUILD" != "--no-build" ]; then
    # ponytail: no cross-compile, so packages match the build architecture.
    cargo build --release --locked --manifest-path "$ROOT/Cargo.toml"
fi
BIN="$ROOT/target/release/$BIN_NAME"
[ -x "$BIN" ] || { echo "binary hilang: $BIN (jalankan tanpa --no-build)" >&2; exit 1; }

rm -rf "$BUILD"
mkdir -p "$BUILD"

# Strip once for both packages (cargo release skips debuginfo but keeps symbols).
STAGED="$BUILD/$BIN_NAME"
cp "$BIN" "$STAGED"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$STAGED" 2>/dev/null || true
fi
BIN="$STAGED"

COMMON_FILES() {
    # $1 = prefix AppDir/root deb
    local prefix="${1:-}"
    install -Dm755 "$BIN" "$prefix/usr/bin/$BIN_NAME"
    install -Dm644 "$PKG/neoterm.desktop" "$prefix/usr/share/applications/neoterm.desktop"
    install -Dm644 "$PKG/neoterm.svg" "$prefix/usr/share/icons/hicolor/scalable/apps/$BIN_NAME.svg"
    [ -f "$PKG/neoterm.png" ] && install -Dm644 "$PKG/neoterm.png" \
        "$prefix/usr/share/icons/hicolor/256x256/apps/$BIN_NAME.png"
    install -Dm644 "$PKG/$APPID.appdata.xml" "$prefix/usr/share/metainfo/$APPID.appdata.xml"
}

# Always-present dependencies: `ldd` links plus the runtime `dlopen` set.
DLOPEN_DEPS="libgl1 libegl1 libxkbcommon0 libwayland-client0 libwayland-cursor0
libwayland-egl1 libxcb1 libfontconfig1"

deb_depends() {
    # `ldd` prints /lib/... symlinks; dpkg -S needs the resolved path.
    { while read -r lib; do
          dpkg -S "$(readlink -f "$lib")" 2>/dev/null | head -1 | cut -d: -f1
      done < <(ldd "$BIN" | awk '/ => \// {print $3}' | sort -u)
      printf '%s\n' $DLOPEN_DEPS
    } | sort -u | paste -sd, - | sed 's/,/, /g'
}

build_deb() {
    local root="$BUILD/deb" size
    COMMON_FILES "$root"
    install -Dm644 "$ROOT/LICENSE" "$root/usr/share/doc/$BIN_NAME/copyright"
    gzip -9c "$ROOT/README.md" > "$root/usr/share/doc/$BIN_NAME/README.md.gz"
    size="$(du -sk "$root/usr" | cut -f1)"

    mkdir -p "$root/DEBIAN"
    cat > "$root/DEBIAN/control" <<EOF
Package: $BIN_NAME
Version: $VERSION
Section: x11
Priority: optional
Architecture: $DEB_ARCH
Depends: $(deb_depends)
Provides: x-terminal-emulator
Maintainer: gylangsatria <gylangsatria@users.noreply.github.com>
Installed-Size: $size
Homepage: https://github.com/gylangsatria/neoterm
Description: Terminal emulator with SSH, SFTP and telnet
 NeoTerm is a GPU-accelerated terminal emulator built on the alacritty terminal
 engine and the egui/eframe renderer. It supports a local shell via PTY, SSH
 with chained jump hosts, SFTP transfers, telnet, JSON profiles with
 PBKDF2/AES-256-CBC secrets, a tab bar, a JavaScript statusbar and a QuickJS
 script engine.
EOF

    cat > "$root/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
    update-alternatives --install /usr/bin/x-terminal-emulator \
        x-terminal-emulator /usr/bin/neoterm 50
    command -v update-desktop-database >/dev/null 2>&1 && \
        update-desktop-database -q /usr/share/applications || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && \
        gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
    cat > "$root/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = remove ]; then
    update-alternatives --remove x-terminal-emulator /usr/bin/neoterm
fi
if [ "$1" = purge ] || [ "$1" = remove ]; then
    command -v update-desktop-database >/dev/null 2>&1 && \
        update-desktop-database -q /usr/share/applications || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && \
        gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
    chmod 755 "$root/DEBIAN/postinst" "$root/DEBIAN/postrm"
    # md5sums so `dpkg -V` is useful.
    (cd "$root" && find usr -type f -exec md5sum {} +) > "$root/DEBIAN/md5sums"

    mkdir -p "$DIST"
    dpkg-deb --root-owner-group --build "$root" \
        "$DIST/${BIN_NAME}_${VERSION}_${DEB_ARCH}.deb" >/dev/null
    echo "deb: $DIST/${BIN_NAME}_${VERSION}_${DEB_ARCH}.deb"
}

# appimagetool; downloaded once into the cache when missing.
appimagetool() {
    local tool="$CACHE/appimagetool"
    if [ ! -x "$tool" ]; then
        mkdir -p "$CACHE"
        echo "unduh appimagetool..." >&2
        curl -fsSL -o "$tool" \
            "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${APPIMAGE_ARCH}.AppImage"
        chmod +x "$tool"
    fi
    # APPIMAGE_EXTRACT_AND_RUN keeps it working in containers without FUSE.
    APPIMAGE_EXTRACT_AND_RUN=1 "$tool" "$@"
}

build_appimage() {
    local dir="$BUILD/${APPID}.AppDir"
    COMMON_FILES "$dir"
    install -Dm644 "$PKG/neoterm.desktop" "$dir/neoterm.desktop"
    install -Dm644 "$PKG/neoterm.svg" "$dir/neoterm.svg"
    # .DirIcon must be a PNG (appimagetool rejects SVG): use the bundled file or render one.
    if [ -f "$PKG/neoterm.png" ]; then
        install -Dm644 "$PKG/neoterm.png" "$dir/neoterm.png"
    elif command -v convert >/dev/null 2>&1; then
        convert -background none -resize 256x256 "$PKG/neoterm.svg" "$dir/neoterm.png"
    else
        echo "peringatan: tak ada PNG ikon dan tak ada ImageMagick; .DirIcon dilewati" >&2
    fi
    [ -f "$dir/neoterm.png" ] && install -Dm644 "$dir/neoterm.png" "$dir/.DirIcon"
    install -Dm644 "$ROOT/LICENSE" "$dir/usr/share/doc/$BIN_NAME/copyright"
    cat > "$dir/AppRun" <<'EOF'
#!/bin/sh
# AppRun: the AppImage entry point; TERM is inherited from the user.
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/neoterm" "$@"
EOF
    chmod 755 "$dir/AppRun"

    mkdir -p "$DIST"
    ARCH="$APPIMAGE_ARCH" appimagetool \
        --no-appstream "$dir" "$DIST/${BIN_NAME}_${VERSION}_${APPIMAGE_ARCH}.AppImage" >/dev/null
    echo "appimage: $DIST/${BIN_NAME}_${VERSION}_${APPIMAGE_ARCH}.AppImage"
}

verify() {
    # Check package contents + validate metadata; runs automatically after a build.
    local deb="$DIST/${BIN_NAME}_${VERSION}_${DEB_ARCH}.deb"
    if [ -f "$deb" ]; then
        local tmp missing=0
        tmp="$(mktemp -d)"
        dpkg-deb -x "$deb" "$tmp"
        for f in "usr/bin/$BIN_NAME" usr/share/applications/neoterm.desktop \
                 usr/share/icons/hicolor/scalable/apps/$BIN_NAME.svg \
                 usr/share/metainfo/$APPID.appdata.xml; do
            [ -e "$tmp/$f" ] || { echo "  deb kurang: $f" >&2; missing=1; }
        done
        "$tmp/usr/bin/$BIN_NAME" --version >/dev/null || { echo "  deb: binary gagal jalan" >&2; missing=1; }
        rm -rf "$tmp"
        if [ "$missing" = 0 ]; then echo "  deb ok: isi + binary"; fi
    fi
    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate "$PKG/neoterm.desktop" && echo "  desktop ok"
    fi
    if command -v appstreamcli >/dev/null 2>&1; then
        appstreamcli validate --no-net "$PKG/$APPID.appdata.xml" >/dev/null 2>&1 \
            && echo "  appstream ok" || echo "  appstream: peringatan (lihat appstreamcli validate)"
    fi
    if [ -f "$DIST/${BIN_NAME}_${VERSION}_${APPIMAGE_ARCH}.AppImage" ]; then
        echo "  appimage ok"
    fi
}

case "$TARGET" in
    deb) build_deb ;;
    appimage) build_appimage ;;
    all) build_deb; build_appimage ;;
    *) echo "usage: packaging/package.sh deb|appimage|all [--no-build]" >&2; exit 2 ;;
esac
verify

