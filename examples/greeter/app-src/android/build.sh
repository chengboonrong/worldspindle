#!/usr/bin/env bash
# Builds the Greeter test APK with SDK command-line tools only (no Gradle).
# Usage: build.sh OUTPUT.apk. Needs ANDROID_HOME (or the default macOS SDK path) and JDK 17+.
set -euo pipefail
mkdir -p "$(dirname "$1")"
out=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
src=$(cd "$(dirname "$0")" && pwd)
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}
bt=$sdk/build-tools/${BUILD_TOOLS:-35.0.0}
jar=$sdk/platforms/${PLATFORM:-android-35}/android.jar
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$bt/aapt2" compile --dir "$src/res" -o "$work/res.zip"
"$bt/aapt2" link -o "$work/base.apk" -I "$jar" --manifest "$src/AndroidManifest.xml" \
  --java "$work/gen" "$work/res.zip"
mkdir "$work/classes"
javac -Xlint:-options -source 11 -target 11 -classpath "$jar" -d "$work/classes" \
  $(find "$src/src" "$work/gen" -name '*.java')
"$bt/d8" --min-api 29 --lib "$jar" --output "$work" $(find "$work/classes" -name '*.class')
(cd "$work" && zip -qj base.apk classes.dex)
"$bt/zipalign" -f -p 4 "$work/base.apk" "$work/aligned.apk"
# A throwaway key: the fixture is never published.
keytool -genkeypair -keystore "$work/key.jks" -storepass android -keypass android -alias fixture \
  -keyalg RSA -keysize 2048 -validity 1 -dname CN=worldspindle-fixture >/dev/null 2>&1
"$bt/apksigner" sign --ks "$work/key.jks" --ks-pass pass:android --out "$out" "$work/aligned.apk"
echo "$out"
