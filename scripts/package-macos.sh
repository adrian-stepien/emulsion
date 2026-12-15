#!/bin/bash
set -euo pipefail

usage() {
    printf 'Usage: %s [output-directory]\n' "${0##*/}"
}

if [[ "${1:-}" == --help ]]; then
    usage
    exit 0
fi
if (( $# > 1 )); then
    usage >&2
    exit 2
fi
if [[ "$(uname -s)" != Darwin ]]; then
    printf 'Run this script on macOS to build Emulsion.app.\n' >&2
    exit 1
fi

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
manifest="$repo_dir/desktop/Cargo.toml"
build_dir="${CARGO_TARGET_DIR:-"$repo_dir/desktop/target"}"
output_dir="${1:-"$repo_dir/desktop/target/macos"}"
mkdir -p -- "$build_dir" "$output_dir"
build_dir="$(cd -- "$build_dir" && pwd -P)"
output_dir="$(cd -- "$output_dir" && pwd -P)"
bundle="$output_dir/Emulsion.app"

bundle_metadata="$repo_dir/desktop/macos/Info.plist"
bundle_id="$(/usr/bin/plutil -extract CFBundleIdentifier raw "$bundle_metadata")"
if [[ -e "$bundle" || -L "$bundle" ]]; then
    if [[ -L "$bundle" ]] ||
        [[ "$(/usr/bin/plutil -extract CFBundleIdentifier raw "$bundle/Contents/Info.plist" 2>/dev/null)" != "$bundle_id" ]]; then
        printf 'The output path is occupied by a different item: %s\n' "$bundle" >&2
        exit 1
    fi
fi

target="${EMULSION_MACOS_TARGET:-$(rustc --print host-tuple)}"
if [[ "$target" != aarch64-apple-darwin && "$target" != x86_64-apple-darwin ]]; then
    printf 'Unsupported macOS target: %s\n' "$target" >&2
    exit 1
fi

# Read the exact version compiled into the app, including on cached builds.
version="$(cargo build --locked --release --manifest-path "$manifest" --target-dir "$build_dir" \
    --target "$target" --message-format=json-render-diagnostics | python3 -c '
import json, sys
for message in map(json.loads, sys.stdin):
    if message["reason"] == "build-script-executed":
        version = dict(message["env"]).get("EMULSION_VERSION")
        if version:
            print(version)
')"
version="${version%%[-+]*}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
    printf 'Could not determine the Emulsion version.\n' >&2
    exit 1
fi

stage="$(mktemp -d "$output_dir/.emulsion-package.XXXXXX")"
cleanup() {
    local status=$?
    if [[ -d "$stage/previous.app" && ! -e "$bundle" && ! -L "$bundle" ]]; then
        mv -- "$stage/previous.app" "$bundle" || {
            printf 'Previous bundle is available at %s\n' "$stage/previous.app" >&2
            return 1
        }
    fi
    rm -rf -- "$stage"
    return "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

staged_bundle="$stage/Emulsion.app"
plist="$staged_bundle/Contents/Info.plist"
mkdir -p -- "$staged_bundle/Contents/MacOS"
install -m 755 "$build_dir/$target/release/emulsion" "$staged_bundle/Contents/MacOS/emulsion"
resources="$staged_bundle/Contents/Resources"
mkdir -p "$resources"
cp -- "$repo_dir/desktop/THIRD-PARTY-NOTICES.txt" "$resources/"
cp -- "$bundle_metadata" "$plist"
# Xcode 26+ produces both a masked Dock icon and the legacy ICNS fallback.
if xcrun --find actool >/dev/null 2>&1 && [[ "$(xcrun --sdk macosx --show-sdk-version | cut -d. -f1)" -ge 26 ]]; then
    icon="$stage/Emulsion.icon"
    mkdir -p "$icon/Assets"
    cp "$repo_dir/desktop/macos/icon.json" "$icon/"
    cp "$repo_dir/desktop/assets/Emulsion.png" "$icon/Assets/"
    xcrun actool --compile "$resources" --platform macosx --minimum-deployment-target 11.0 \
        --target-device mac --app-icon Emulsion --output-partial-info-plist "$stage/icon.plist" \
        "$icon" >/dev/null
    /usr/bin/plutil -insert CFBundleIconName -string Emulsion "$plist"
else
    icons="$stage/Emulsion.iconset"
    mkdir -p "$icons"
    for size in 16 32 128 256 512; do
        for scale in 1 2; do
            pixels=$((size * scale))
            suffix=""
            if [[ $scale == 2 ]]; then suffix="@2x"; fi
            /usr/bin/sips -z "$pixels" "$pixels" "$repo_dir/desktop/assets/Emulsion.png" \
                --out "$icons/icon_${size}x${size}${suffix}.png" >/dev/null
        done
    done
    /usr/bin/iconutil -c icns "$icons" -o "$staged_bundle/Contents/Resources/Emulsion.icns"
fi
/usr/bin/plutil -insert CFBundleShortVersionString -string "$version" "$plist"
/usr/bin/plutil -lint "$plist"
/usr/bin/codesign --sign - "$staged_bundle"
/usr/bin/codesign --verify --strict "$staged_bundle"

if [[ -d "$bundle" ]]; then
    mv -- "$bundle" "$stage/previous.app"
fi
mv -- "$staged_bundle" "$output_dir/"
printf '%s\n' "$bundle"
