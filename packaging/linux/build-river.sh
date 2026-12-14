#!/usr/bin/env bash
# Builds the river Wayland compositor, which Tessera runs in as its window
# manager, together with the libraries it needs in newer versions than
# Ubuntu 24.04 / Pop!_OS 24.04 ship (wlroots 0.20, pixman, libxkbcommon,
# libdisplay-info, libinput) - all into one prefix, so that the system's own
# libraries stay untouched. Then installs `tessera-session`, the program
# the login screen starts for the session "Tessera (river)".
#
#   packaging/linux/build-river.sh --install-deps   # once: apt packages (sudo)
#   packaging/linux/build-river.sh                  # build into $PREFIX
#   packaging/linux/build-river.sh --session        # login screen entry (sudo)
#
# Environment: PREFIX (default ~/.local/opt/river), SRC (sources and build
# trees, default ~/.cache/tessera-river-build), JOBS.
set -euo pipefail

PREFIX=${PREFIX:-$HOME/.local/opt/river}
SRC=${SRC:-$HOME/.cache/tessera-river-build}
JOBS=${JOBS:-$(nproc)}

# Versions this script was written for; river tracks one zig release.
RIVER_TAG=v0.5.2
WLROOTS_TAG=0.20.2
PIXMAN_TAG=pixman-0.46.4
# 1.12.4: newer releases need meson >= 1.4, Ubuntu 24.04 has 1.3.
XKBCOMMON_TAG=xkbcommon-1.12.4
DISPLAY_INFO_TAG=0.3.0
# river 0.5 uses libinput 1.28 API (three-finger drag); 24.04 has 1.25.
LIBINPUT_TAG=1.29.2
ZIG_VERSION=0.17.1
ZIG_SHA256=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a

APT_PACKAGES=(
    build-essential git curl xz-utils pkg-config meson ninja-build cmake bison scdoc
    hwdata xkb-data xwayland
    libwayland-dev wayland-protocols libdrm-dev libinput-dev libevdev-dev libseat-dev
    libmtdev-dev libwacom-dev
    libudev-dev libgbm-dev libegl-dev libgles-dev libvulkan-dev glslang-tools
    libxcb1-dev libxcb-composite0-dev libxcb-icccm4-dev libxcb-res0-dev
    libxcb-ewmh-dev libxcb-render0-dev libxcb-xfixes0-dev
)

say() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }

install_deps() {
    say "Installing build dependencies (sudo apt)"
    sudo apt-get update
    sudo apt-get install -y "${APT_PACKAGES[@]}"
}

install_session() {
    local desktop=/usr/share/wayland-sessions/tessera-river.desktop
    [[ -x "$PREFIX/bin/tessera-session" ]] || {
        echo "Build first: $PREFIX/bin/tessera-session is missing." >&2
        exit 1
    }
    say "Installing $desktop (sudo)"
    sudo tee "$desktop" >/dev/null <<DESKTOP
[Desktop Entry]
Name=Tessera (river)
Comment=Zones and tiling: Tessera as the window manager of the river compositor
Exec=$PREFIX/bin/tessera-session
Type=Application
DesktopNames=river
DESKTOP
    local init="${XDG_CONFIG_HOME:-$HOME/.config}/river/init"
    if [[ ! -e "$init" ]]; then
        say "Installing $init"
        mkdir -p "$(dirname "$init")"
        install -m 0755 "$(dirname "$0")/river-init" "$init"
    else
        echo "$init exists, left as it is (example: packaging/linux/river-init)."
    fi
    local portals="${XDG_CONFIG_HOME:-$HOME/.config}/xdg-desktop-portal/river-portals.conf"
    if [[ ! -e "$portals" ]]; then
        say "Installing $portals"
        mkdir -p "$(dirname "$portals")"
        install -m 0644 "$(dirname "$0")/river-portals.conf" "$portals"
    else
        echo "$portals exists, left as it is (example: packaging/linux/river-portals.conf)."
    fi
}

# Clones (or reuses) a repository at a tag.
fetch() {
    local url=$1 tag=$2 dir=$SRC/$3
    if [[ ! -d "$dir/.git" ]]; then
        git clone --quiet --depth 1 --branch "$tag" "$url" "$dir"
    else
        git -C "$dir" fetch --quiet --depth 1 origin tag "$tag"
        git -C "$dir" checkout --quiet "$tag"
    fi
}

meson_build() {
    local name=$1; shift
    say "Building $name"
    local dir=$SRC/$name
    meson setup --reconfigure "$dir/build" "$dir" \
        --prefix="$PREFIX" --libdir=lib --buildtype=release "$@" \
        || meson setup "$dir/build" "$dir" \
            --prefix="$PREFIX" --libdir=lib --buildtype=release "$@"
    ninja -C "$dir/build" -j "$JOBS"
    ninja -C "$dir/build" install
}

build() {
    mkdir -p "$SRC" "$PREFIX"
    export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    export LD_LIBRARY_PATH="$PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

    fetch https://gitlab.freedesktop.org/pixman/pixman.git "$PIXMAN_TAG" pixman
    meson_build pixman -Dtests=disabled -Ddemos=disabled -Dgtk=disabled -Dlibpng=disabled

    fetch https://gitlab.freedesktop.org/emersion/libdisplay-info.git "$DISPLAY_INFO_TAG" libdisplay-info
    meson_build libdisplay-info

    fetch https://github.com/xkbcommon/libxkbcommon.git "$XKBCOMMON_TAG" libxkbcommon
    meson_build libxkbcommon -Denable-docs=false -Denable-tools=false -Denable-x11=false \
        -Denable-wayland=false -Denable-xkbregistry=false \
        -Dxkb-config-root=/usr/share/X11/xkb -Dx-locale-root=/usr/share/X11/locale

    fetch https://gitlab.freedesktop.org/libinput/libinput.git "$LIBINPUT_TAG" libinput
    meson_build libinput -Ddebug-gui=false -Dtests=false -Ddocumentation=false

    fetch https://gitlab.freedesktop.org/wlroots/wlroots.git "$WLROOTS_TAG" wlroots
    meson_build wlroots -Dexamples=false -Dxwayland=enabled -Dbackends=drm,libinput \
        -Drenderers=gles2,vulkan -Dlibliftoff=disabled -Dsession=enabled

    say "Fetching zig $ZIG_VERSION"
    local zig_dir=$SRC/zig-x86_64-linux-$ZIG_VERSION
    if [[ ! -x "$zig_dir/zig" ]]; then
        local tarball=$SRC/zig-$ZIG_VERSION.tar.xz
        curl -fL --proto '=https' -o "$tarball" \
            "https://ziglang.org/download/$ZIG_VERSION/zig-x86_64-linux-$ZIG_VERSION.tar.xz"
        echo "$ZIG_SHA256  $tarball" | sha256sum -c -
        tar -xf "$tarball" -C "$SRC"
    fi

    fetch https://codeberg.org/river/river.git "$RIVER_TAG" river
    say "Building river $RIVER_TAG"
    (cd "$SRC/river" && "$zig_dir/zig" build -Doptimize=ReleaseSafe -Dxwayland --prefix "$PREFIX" install)

    say "Installing $PREFIX/bin/tessera-session"
    install -m 0755 "$(dirname "$0")/tessera-session" "$PREFIX/bin/tessera-session"
    sed -i "s|@PREFIX@|$PREFIX|" "$PREFIX/bin/tessera-session"

    say "Done: $("$PREFIX/bin/river" -version 2>/dev/null || echo river) in $PREFIX"
    echo "Try it nested in your current session:  $PREFIX/bin/tessera-session"
    echo "Login screen entry:                     $0 --session"
}

case "${1:-}" in
    --install-deps) install_deps ;;
    --session) install_session ;;
    "") build ;;
    *) echo "Usage: $0 [--install-deps | --session]" >&2; exit 2 ;;
esac
