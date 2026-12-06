#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
target=$(rustc -vV | sed -n 's/^host: //p')
case "$target" in
    x86_64-apple-darwin) platform=macos-x64 ;;
    aarch64-apple-darwin) platform=macos-arm64 ;;
    x86_64-unknown-linux-gnu) platform=linux-x64 ;;
    aarch64-unknown-linux-gnu) platform=linux-arm64 ;;
    *) printf 'Unsupported Rust host: %s\n' "$target" >&2; exit 1 ;;
esac

cargo build --locked --release --bin drj --target-dir target --target "$target"
mkdir -p target/dist
stage=$(mktemp -d target/dist/.package.XXXXXX)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/drj"
install -m 644 LICENSE "$stage/drj/LICENSE"
install -m 755 "target/$target/release/drj" "$stage/drj/drj"
# ponytail: Mocon takes a literal program path. Reuse the Windows manifest with the Unix filename.
sed 's/^program = "drj\.exe"[[:space:]]*$/program = "drj"/' plugin.toml > "$stage/drj/plugin.toml"
archive="target/dist/drj-$platform.tar.gz"
tar -czf "$stage/package.tar.gz" -C "$stage" drj
mv -f "$stage/package.tar.gz" "$archive"
printf '%s\n' "$archive"
