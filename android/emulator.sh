#!/usr/bin/env bash
# Exercise the same native app on the x86_64 Android emulator available on Linux CI.
# Only this temporary emulator build uses x86_64. The distributed APK is ARM64.
set -euo pipefail
cd "$(dirname "$0")/../target/android/x86_64"
tools="$ANDROID_HOME/build-tools/35.0.0"
tools_dir="$ANDROID_HOME/cmdline-tools/latest/bin"
if [[ ! -x "$tools_dir/sdkmanager" ]]; then
  tools_dir=$(dirname "$(find "$ANDROID_HOME/cmdline-tools" -type f -name sdkmanager -print -quit)")
fi
export PATH="$tools_dir:$ANDROID_HOME/emulator:$ANDROID_HOME/platform-tools:$PATH"
image='system-images;android-34;default;x86_64'
sdkmanager "emulator" "platform-tools" "$image" >/dev/null
echo no | avdmanager create avd --name DockPilotTest -k "$image" --force
if [[ ! -w /dev/kvm && "${GITHUB_ACTIONS:-}" == true ]]; then
  sudo chown "$(id -un)" /dev/kvm
fi
keytool -genkeypair -keystore test.p12 -alias emulator -keyalg RSA -validity 2 \
  -storepass android -dname "CN=Emulator"
"$tools/apksigner" sign --ks test.p12 --ks-pass pass:android --out test.apk unsigned.apk
emulator @DockPilotTest -no-window -gpu swiftshader_indirect -noaudio -no-snapshot -no-boot-anim > emulator.log 2>&1 &
emu=$!
trap 'if [[ $? != 0 ]]; then tail -60 emulator.log; adb logcat -d -t 200 || true; fi; kill "$emu" || true' EXIT
timeout 120 adb wait-for-device
timeout 260 bash -c 'until [[ "$(adb shell getprop sys.boot_completed | tr -d "\r")" = 1 ]]; do sleep 2; done'
adb shell input keyevent 82
adb shell wm size 1080x2340
adb shell wm density 440
adb install test.apk
adb shell am start -W -n com.corbetq.dockpilot/android.app.NativeActivity
sleep 5
adb exec-out screencap -p > login.png
adb shell pidof com.corbetq.dockpilot
adb shell input tap 540 1920
sleep 3
adb exec-out screencap -p > dashboard.png
adb shell pidof com.corbetq.dockpilot
adb shell dumpsys activity activities | grep -E '(mResumedActivity|topResumedActivity).*com.corbetq.dockpilot'
