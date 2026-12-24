#!/usr/bin/env bash
# Run the ARM64 package with a disposable test signature via Android 15 ARM translation.
set -euo pipefail
cd "$(dirname "$0")/../target/android/arm64-v8a"
tools="$ANDROID_HOME/build-tools/35.0.0"
tools_dir="$ANDROID_HOME/cmdline-tools/latest/bin"
if [[ ! -x "$tools_dir/sdkmanager" ]]; then
  tools_dir=$(dirname "$(find "$ANDROID_HOME/cmdline-tools" -type f -name sdkmanager -print -quit)")
fi
export PATH="$tools_dir:$ANDROID_HOME/emulator:$ANDROID_HOME/platform-tools:$PATH"
image='system-images;android-35;google_apis;x86_64'
timeout 160 sdkmanager --install "emulator" "$image" >/dev/null
export ANDROID_AVD_HOME="$RUNNER_TEMP/dockpilot-avd"
mkdir -p "$ANDROID_AVD_HOME"
timeout 30 avdmanager create avd -n DockPilotTest -k "$image" -d pixel_5 -p "$ANDROID_AVD_HOME/DockPilotTest.avd" --force
avdmanager list avd
if [[ ! -s "$ANDROID_AVD_HOME/DockPilotTest.ini" && -e "$ANDROID_AVD_HOME/DockPilotTest.avd/config.ini" ]]; then
  printf 'avd.ini.encoding=UTF-8\npath=%s\ntarget=android-35\n' "$ANDROID_AVD_HOME/DockPilotTest.avd" > "$ANDROID_AVD_HOME/DockPilotTest.ini"
fi
emulator -list-avds | grep -Fx DockPilotTest
if [[ ! -w /dev/kvm && "${GITHUB_ACTIONS:-}" == true ]]; then
  sudo chown "$(id -un)" /dev/kvm
fi
keytool -genkeypair -keystore test.p12 -alias emulator -keyalg RSA -validity 2 \
  -storepass android -dname "CN=Emulator"
"$tools/apksigner" sign --ks test.p12 --ks-pass pass:android --out test.apk unsigned.apk
emulator -avd DockPilotTest -port 5554 -no-window -gpu swiftshader -no-audio -no-snapshot -no-boot-anim -no-metrics -camera-back none > emulator.log 2>&1 &
emu=$!
finish_emulator() {
  result=$?
  if ((result != 0)); then
    tail -30 emulator.log
    timeout 10 adb shell dumpsys window | grep -E 'mCurrentFocus=|mFocusedApp=' || true
    timeout 10 adb logcat -d -b crash | tail -90 || true
    timeout 10 adb logcat -d | grep -Ei 'dockpilot|AndroidRuntime|nativeactivity|panicked|ANR in' | tail -100 || true
    timeout 10 adb exec-out screencap -p > failure.png || true
  fi
  kill "$emu" || true
  exit "$result"
}
trap finish_emulator EXIT
sleep 10
tail -30 emulator.log
kill -0 "$emu"
timeout 70 adb wait-for-device
timeout 140 bash -c 'until [[ "$(adb shell getprop sys.boot_completed | tr -d "\r")" = 1 ]]; do sleep 2; done'
adb shell getprop ro.product.cpu.abilist
adb shell svc power stayon true
adb shell input keyevent 82
adb shell wm size 1080x2340
adb shell wm density 440
timeout 60 adb install test.apk
adb shell pm grant com.corbetq.dockpilot android.permission.POST_NOTIFICATIONS
adb shell wm dismiss-keyguard
adb logcat -c
timeout 45 adb shell am start -n com.corbetq.dockpilot/android.app.NativeActivity
# A translated ARM64 first launch can outlast the system's am start -W timeout.
# The splash screen also has a live process, so wait for the real app window.
timeout 115 bash -c '
  until adb shell dumpsys window | grep -E "mCurrentFocus=Window.*com[.]corbetq[.]dockpilot/android[.]app[.]NativeActivity"; do
    if adb logcat -d -b crash | grep -q com.corbetq.dockpilot; then exit 1; fi
    sleep 2
  done'
sleep 5
adb exec-out screencap -p > login.png
adb shell pidof com.corbetq.dockpilot
# Compare the middle of both frames, excluding system bars and their clock.
# Android screencap without -p produces raw pixels with a short header.
adb exec-out screencap > "$RUNNER_TEMP/login.raw"
# First display the account pair, then enter the demo via the fixed header.
adb shell input tap 725 825
sleep 2
adb exec-out screencap -p > standard-root.png
adb shell input tap 810 158
sleep 3
adb exec-out screencap -p > dashboard.png
adb exec-out screencap > "$RUNNER_TEMP/dashboard.raw"
size=$(stat -c %s "$RUNNER_TEMP/login.raw")
test "$size" -gt 1000000
test "$size" -eq "$(stat -c %s "$RUNNER_TEMP/dashboard.raw")"
if cmp -s -i "$((size / 4))" -n "$((size / 2))" "$RUNNER_TEMP/login.raw" "$RUNNER_TEMP/dashboard.raw"; then
  echo "L’écran n’a pas changé après le lancement de la démo." >&2
  exit 1
fi
adb shell pidof com.corbetq.dockpilot
adb shell dumpsys activity activities | grep -E '(mResumedActivity|topResumedActivity).*com.corbetq.dockpilot'

# In the offline demo, exercise the native foreground service and the asynchronous
# notification after leaving the activity. No SSH account or real server is used.
adb shell input tap 880 158
sleep 1
adb exec-out screencap -p > dark-dashboard.png
adb shell input tap 1000 158
sleep 2
adb exec-out screencap -p > settings.png
adb shell input tap 540 535
timeout 12 bash -c '
  until adb shell dumpsys activity services com.corbetq.dockpilot | grep -E "isForeground=true.*foregroundId=9000"; do
    sleep 1
  done'
adb shell input keyevent KEYCODE_HOME
timeout 15 bash -c '
  until adb shell cmd notification list | grep -F "|com.corbetq.dockpilot|1|"; do
    sleep 1
  done'
adb shell pidof com.corbetq.dockpilot
timeout 40 bash -c '
  while adb shell dumpsys activity services com.corbetq.dockpilot | grep -q "isForeground=true"; do
    sleep 2
  done'
adb shell pidof com.corbetq.dockpilot
