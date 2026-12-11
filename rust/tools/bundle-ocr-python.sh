#!/bin/sh
set -eu

cache=$1
requirements=$2
release=20261201
asset="cpython-3.12.16+$release-aarch64-apple-darwin-install_only_stripped.tar.gz"
digest=36a3944fac60849b70a557f7b3ae6bbe71ffd8776a903b836e9517067de83f65
key=$(cat "$requirements" | shasum -a 256 | cut -d ' ' -f 1)

if [ -x "$cache/$release-$key/bin/python3" ]; then
  printf '%s\n' "$cache/$release-$key"
  exit
fi

mkdir -p "$cache"
scratch=$(mktemp -d "$cache/.python.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
curl -fsSL --retry 2 -o "$scratch/$asset" \
  "https://github.com/astral-sh/python-build-standalone/releases/download/$release/$asset"
printf '%s  %s\n' "$digest" "$scratch/$asset" | shasum -a 256 -c >&2
tar -xzf "$scratch/$asset" -C "$scratch"
python="$scratch/python/bin/python3"
"$python" -I -B -m pip --isolated --disable-pip-version-check install --no-cache-dir --no-compile \
  --only-binary=:all: -r "$requirements" >&2
"$python" -I -B -m pip --isolated --disable-pip-version-check check >&2
"$python" -I -B -c 'import modal' >&2
mv "$scratch/python" "$cache/$release-$key"
printf '%s\n' "$cache/$release-$key"
