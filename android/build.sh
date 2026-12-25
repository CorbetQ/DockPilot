#!/usr/bin/env bash
# Build an unsigned NativeActivity APK with Rust and the official Android SDK/NDK.
set -euo pipefail
cd "$(dirname "$0")/.."
abi=${1:-arm64-v8a}
case "$abi" in
  arm64-v8a) rust=aarch64-linux-android ;;
  x86_64) rust=x86_64-linux-android ;;
  *) echo "ABI inconnue" >&2; exit 1 ;;
esac
ndk="${ANDROID_NDK_HOME:?}/toolchains/llvm/prebuilt/linux-x86_64/bin"
tools="${ANDROID_TOOLS:-$ANDROID_HOME/build-tools/35.0.0}"
jar="${ANDROID_JAR:-$ANDROID_HOME/platforms/android-35/android.jar}"
dir="$PWD/target/android/$abi"
agents="${AGENTS_DIR:-$PWD/target/agents}"
version="${VERSION_NAME:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)}"
prefix=${rust//-/_}
export "CC_${prefix}=$ndk/${rust}26-clang"
export "AR_${prefix}=$ndk/llvm-ar"
export "CARGO_TARGET_${prefix^^}_LINKER=$ndk/${rust}26-clang"

cargo rustc --release --locked -p dockpilot --target "$rust" --lib --crate-type cdylib \
  -- -C link-arg=-Wl,-z,max-page-size=16384
mkdir -p "$dir"/{assets/agents,res/drawable-nodpi,res/drawable,lib/"$abi",bridge}
# The Android service and biometric prompt require instantiable DEX classes.
# Their callbacks are implemented in the same Rust library as NativeActivity.
bridge="$dir/bridge"
cargo run --locked -p dockpilot-android-bridge -- "$bridge"
"$tools/d8" --min-api 26 --lib "$jar" --output "$dir" \
  "$bridge/MonitorService.class" "$bridge/BiometricCallback.class" "$bridge/LocalActivity.class"
for arch in aarch64 x86_64; do
  cp "$agents/dockpilot-agent-$arch" "$dir/assets/agents/"
done
cp assets/*LICENSE* "$dir/assets/"
cp assets/icon.png "$dir/res/drawable-nodpi/dockpilot.png"
cp app/src/android/ic_monitor.xml "$dir/res/drawable/"
cp android/AndroidManifest.xml "$dir/"
cp "target/$rust/release/libdockpilot.so" "$dir/lib/$abi/"
cd "$dir"
"$ndk/llvm-nm" -D "lib/$abi/libdockpilot.so" | grep ' T ANativeActivity_onCreate$'
for method in onStartCommand stopped; do
  "$ndk/llvm-nm" -D "lib/$abi/libdockpilot.so" | grep " T Java_com_corbetq_dockpilot_MonitorService_${method}$"
done
for method in route onActivityResult; do
  "$ndk/llvm-nm" -D "lib/$abi/libdockpilot.so" | grep " T Java_com_corbetq_dockpilot_LocalActivity_${method}$"
done
for method in onAuthenticationSucceeded onAuthenticationError onClick; do
  "$ndk/llvm-nm" -D "lib/$abi/libdockpilot.so" | grep " T Java_com_corbetq_dockpilot_BiometricCallback_${method}$"
done
"$tools/aapt2" compile --dir res -o resources.zip
"$tools/aapt2" link -I "$jar" --manifest AndroidManifest.xml -A assets \
  --version-code "${VERSION_CODE:-1}" --version-name "$version" resources.zip -o package.apk
zip -q -0 package.apk classes.dex "lib/$abi/libdockpilot.so"
"$tools/zipalign" -P 16 -f 4 package.apk unsigned.apk
"$tools/zipalign" -c -P 16 4 unsigned.apk
"$tools/aapt" dump badging unsigned.apk | grep -E '^(package|native-code|launchable-activity|sdkVersion|targetSdkVersion):'
