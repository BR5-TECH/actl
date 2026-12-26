#!/bin/sh
# Installs actl from the releases of https://github.com/BR5-TECH/actl
#
#   curl -fsSL https://raw.githubusercontent.com/BR5-TECH/actl/main/install.sh | sh
#
# ACTL_VERSION      a version such as 0.1.0. The default is the latest release.
# ACTL_INSTALL_DIR  the folder of the program. The default is ~/.local/bin.
set -eu

repo="https://github.com/BR5-TECH/actl"
folder="${ACTL_INSTALL_DIR:-$HOME/.local/bin}"

fail() {
    echo "install.sh: $1" >&2
    exit 1
}

get() {
    curl --proto '=https' --tlsv1.2 -fsSL "$@"
}

main() {
    command -v curl >/dev/null 2>&1 || fail "curl is missing"
    command -v tar >/dev/null 2>&1 || fail "tar is missing"

    case "$(uname -s)" in
        Darwin) system="apple-darwin" ;;
        Linux) system="unknown-linux-musl" ;;
        *) fail "no program for $(uname -s). Use: cargo install --git $repo actl" ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) machine="x86_64" ;;
        arm64 | aarch64) machine="aarch64" ;;
        *) fail "no program for $(uname -m). Use: cargo install --git $repo actl" ;;
    esac

    version="${ACTL_VERSION:-}"
    if [ -z "$version" ]; then
        # The address of the latest release ends with its tag.
        latest=$(get -o /dev/null -w '%{url_effective}' "$repo/releases/latest")
        version="${latest##*/v}"
    fi
    version="${version#v}"
    case "$version" in
        [0-9]*.[0-9]*.[0-9]*) ;;
        *) fail "cannot find the latest version. Set ACTL_VERSION, for example 0.1.0" ;;
    esac

    name="actl-$machine-$system"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    base="$repo/releases/download/v$version"
    get -o "$work/$name.tgz" "$base/$name.tgz" || fail "cannot get $base/$name.tgz"
    get -o "$work/$name.tgz.sha256" "$base/$name.tgz.sha256" || fail "cannot get the checksum"

    want=$(cut -d ' ' -f 1 "$work/$name.tgz.sha256")
    if command -v sha256sum >/dev/null 2>&1; then
        have=$(sha256sum "$work/$name.tgz" | cut -d ' ' -f 1)
    else
        have=$(shasum -a 256 "$work/$name.tgz" | cut -d ' ' -f 1)
    fi
    [ -n "$want" ] && [ "$want" = "$have" ] || fail "the checksum of $name.tgz is wrong"

    tar -xzf "$work/$name.tgz" -C "$work"
    mkdir -p "$folder"
    # The new file takes the place of the old one in one step.
    cp "$work/$name/actl" "$folder/.actl.new"
    chmod 755 "$folder/.actl.new"
    mv "$folder/.actl.new" "$folder/actl"

    "$folder/actl" --version >/dev/null || fail "$folder/actl does not run"
    echo "actl $version is in $folder"
    case ":$PATH:" in
        *":$folder:"*) ;;
        *) echo "Add it to your PATH: export PATH=\"$folder:\$PATH\"" ;;
    esac
}

# The whole script is read before anything runs, so a lost connection does
# nothing.
main "$@"
