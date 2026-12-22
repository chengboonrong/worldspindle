#!/usr/bin/env bash
# Builds the Greeter test app for the iOS Simulator with swiftc only (no Xcode project).
# Usage: build.sh OUTPUT.app. Needs Xcode on an Apple Silicon Mac.
set -euo pipefail
mkdir -p "$(dirname "$1")"
out=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
src=$(cd "$(dirname "$0")" && pwd)
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
rm -rf "$out" && mkdir -p "$out"
xcrun --sdk iphonesimulator swiftc -parse-as-library -O -sdk "$sdk" \
  -target arm64-apple-ios17.0-simulator -o "$out/Greeter" "$src/Greeter.swift"
cp "$src/Info.plist" "$out/Info.plist"
# Ad hoc signature: the simulator requires one, and the fixture is never published.
codesign --force --sign - "$out"
echo "$out"
