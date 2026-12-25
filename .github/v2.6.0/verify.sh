#!/usr/bin/env bash
# Run from the directory containing the signed APK and input manifest.
set -euo pipefail
tools="${ANDROID_TOOLS:-$ANDROID_HOME/build-tools/35.0.0}"
apk=DockPilot-Android-ARM64.apk
"$tools/apksigner" verify --verbose --print-certs "$apk" > verification.txt
grep -Fx 'Number of signers: 1' verification.txt
grep -Fx 'Verified using v2 scheme (APK Signature Scheme v2): true' verification.txt
grep -Fx 'Verified using v3 scheme (APK Signature Scheme v3): true' verification.txt
fingerprint=$(jq -er .android.certificate_sha256 release-source.json)
grep -Fx "Signer #1 certificate SHA-256 digest: $fingerprint" verification.txt
"$tools/zipalign" -c -P 16 4 "$apk"
"$tools/aapt" dump badging "$apk" > manifest.txt
grep -F "package: name='com.corbetq.dockpilot' versionCode='19' versionName='2.6.0'" manifest.txt
grep -E "^native-code: 'arm64-v8a' *$" manifest.txt
bash "$GITHUB_WORKSPACE/android/verify-update.sh"
mv verification.txt manifest.txt "$RUNNER_TEMP/"
