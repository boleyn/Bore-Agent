#!/bin/sh
# Build on the target machine, or supply a Rust target and a configured linker.
set -eu
cd "$(dirname "$0")/.."
if [ "$#" -eq 0 ]; then
  target=$(rustc -vV | sed -n 's/^host: //p')
  dir=release
else
  target=$1
  dir=$target/release
  set -- --target "$target"
fi
case "$target" in
  aarch64-apple-darwin) name=darwin-arm64 ;;
  x86_64-apple-darwin) name=darwin-amd64 ;;
  x86_64-pc-windows-msvc|x86_64-pc-windows-gnu) name=windows-amd64.exe ;;
  aarch64-unknown-linux-gnu) name=linux-arm64 ;;
  x86_64-unknown-linux-gnu) name=linux-amd64 ;;
  *) echo "Unsupported CLI build target $target" >&2; exit 1 ;;
esac
src=bore-host
case "$name" in *.exe) src=$src.exe ;; esac
out=.aistudio/device-downloads
cargo build --release --locked -p bore-host "$@"
mkdir -p "$out"
tmp=$(mktemp ".aistudio/.build.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
cp "${CARGO_TARGET_DIR:-target}/$dir/$src" "$tmp"
chmod 755 "$tmp"
case "$name" in
  darwin-*) sh scripts/sign-macos-cli.sh "$tmp" "$out/bore-$name" ;;
esac
mv "$tmp" "$out/bore-$name"
printf '%s\n' "$out/bore-$name"
