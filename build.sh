#!/bin/bash
set -euo pipefail

if [[ $# != 0 ]]; then
    echo 'Usage: ./build.sh' >&2
    exit 2
fi

cd -- "$(dirname "$0")"
case "$(uname -s)" in
    Darwin)
        exec ./scripts/package-macos.sh "$PWD/dist"
        ;;
    Linux)
        host="$(rustc --print host-tuple)"
        target="${CARGO_TARGET_DIR:-desktop/target}"
        cargo build --locked --release --bin emulsion --manifest-path desktop/Cargo.toml \
            --target "$host" --target-dir "$target"
        mkdir -p dist
        if [[ -d dist/emulsion ]]; then
            echo 'Cannot replace dist/emulsion because it is a directory.' >&2
            exit 1
        fi
        install -m 644 desktop/THIRD-PARTY-NOTICES.txt dist/THIRD-PARTY-NOTICES.txt
        install -m 755 "$target/$host/release/emulsion" dist/emulsion
        echo "$PWD/dist/emulsion"
        ;;
    *)
        echo 'Use build.sh on macOS or Linux and build.cmd on Windows.' >&2
        exit 1
        ;;
esac
