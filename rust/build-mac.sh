#!/bin/sh
set -eu

cd "$(dirname "$0")"
java_dir=${JAVA_HOME:-$(/usr/libexec/java_home)}
"${MAVEN:-mvn}" -B -f ../pom.xml "$@" package
"${CARGO:-cargo}" test --locked
"${CARGO:-cargo}" build --locked --release

mkdir -p dist
stage=$(mktemp -d "$PWD/target/macos.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Corpus Search.app"
resources="$app/Contents/Resources"
mkdir -p "$resources/bridge" "$app/Contents/MacOS"
cp macos/Info.plist "$app/Contents/Info.plist"
cp macos/AppIcon.icns "$resources/"
swiftc -target arm64-apple-macos14.5 -module-cache-path "$PWD/target/swift-cache" -O macos/Launcher.swift macos/NativePDFPreview.swift macos/NativeWordPreview.swift -o "$app/Contents/MacOS/Corpus Search"
cp target/release/corpus-search "$resources/"
cp ocr/yigdzin.py ocr/modal "$resources/"
python_dir=$(sh tools/bundle-ocr-python.sh "$PWD/target/ocr-python" "$PWD/ocr/requirements-mac.txt")
cp -cR "$python_dir" "$resources/python"
"$resources/modal" --version
swiftc -target arm64-apple-macos14.5 -module-cache-path "$PWD/target/swift-cache" -parse-as-library -O macos/OcrTool.swift -o "$resources/corpus-ocr"
cp ../target/tibetan-document-search-0.1.0.jar "$resources/bridge/"
cp -R ../target/lib "$resources/bridge/"
"$java_dir/bin/jlink" --add-modules java.se,jdk.unsupported,jdk.charsets,jdk.crypto.ec,jdk.zipfs \
  --strip-debug --no-header-files --no-man-pages --output "$resources/runtime"
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"
if [ -e "dist/Corpus Search.app" ]; then
  mv "dist/Corpus Search.app" "$stage/Previous.app"
fi
if ! mv "$app" dist/; then
  if [ -e "$stage/Previous.app" ]; then mv "$stage/Previous.app" dist/; fi
  exit 1
fi
printf '%s\n' "$PWD/dist/Corpus Search.app"
