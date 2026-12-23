#!/bin/bash
# Build Lane for 64-bit Linux:
#
#   scripts/package-linux.sh
#
#   dist/Lane-<version>-linux-x86_64.tar.gz   its bin and share folders go into ~/.local
#
# Runs on Linux, or on Windows in Git Bash, where it needs Zig, cargo-zigbuild and
# `rustup target add x86_64-unknown-linux-gnu`.
set -euo pipefail
cd "$(dirname "$0")/.."

target=x86_64-unknown-linux-gnu
# The compiler writes where each source file was into the program. Not whose home folder that was,
# or where in it Lane is. When both fit, the later one counts.
home=$HOME
here=$PWD
if [ "$(uname -s)" != Linux ]; then home=$(cygpath -w "$home"); here=$(cygpath -w "$here"); fi
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$home=/build"$'\x1f'"--remap-path-prefix=$here=/build/lane"
if [ "$(uname -s)" = Linux ]; then
  cargo build --release --locked --target $target -p lane-linux
else
  # Against an older C library than most systems have, so it runs on those too.
  cargo zigbuild --release --locked --target $target.2.35 -p lane-linux
fi
for folder in "$home" "$here"; do
  if grep -aqF "$folder" target/$target/release/lane-linux; then echo "the program still names $folder" >&2; exit 1; fi
done

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
id=io.github.beroris.lane
name=Lane-$version-linux-x86_64
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/$name
mkdir -p dist "$root/bin" "$root/share/applications" "$root/share/doc/lane" "$root"/share/icons/hicolor/{scalable,256x256}/apps
cp target/$target/release/lane-linux "$root/bin/lane"
cp platforms/linux/res/$id.desktop "$root/share/applications/"
cp assets/icon.svg "$root/share/icons/hicolor/scalable/apps/$id.svg"
cp assets/icon.png "$root/share/icons/hicolor/256x256/apps/$id.png"
cp LICENSE assets/fonts/Geist-LICENSE.txt "$root/share/doc/lane/"

# Windows has no "may be run" mark on files, so the modes are given here.
tar -C "$work" --owner=0 --group=0 --sort=name --mode=u=rwX,go=rX --exclude=bin/lane -cf "$work/lane.tar" "$name"
tar -C "$work" --owner=0 --group=0 --mode=755 -rf "$work/lane.tar" "$name/bin/lane"
gzip -9c "$work/lane.tar" > "dist/$name.tar.gz"
echo "wrote dist/$name.tar.gz"
