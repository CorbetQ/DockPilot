#!/usr/bin/env bash
# Run the ARM64 package with a disposable test signature via Android 15 ARM translation.
set -euo pipefail
cd "$(dirname "$0")/.."
apk="$PWD/DockPilot-Android-ARM64.apk"
mkdir -p target/android/arm64-v8a
cd target/android/arm64-v8a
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
if [[ "${1:-}" != --upgrade ]]; then
if ! command -v convert >/dev/null && [[ "${GITHUB_ACTIONS:-}" == true ]]; then
  sudo apt-get update -qq
  sudo apt-get install -y --no-install-recommends imagemagick
fi
keytool -genkeypair -keystore test.p12 -alias emulator -keyalg RSA -validity 2 \
  -storepass android -dname "CN=Emulator"
"$tools/apksigner" sign --ks test.p12 --ks-pass pass:android --out test.apk unsigned.apk
fi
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
# A freshly booted AVD can put a Pixel Launcher ANR over a healthy activity.
# Only dismiss that specific package on this disposable emulator. DockPilot
# crashes and ANRs must still fail the test, including during an upgrade.
wait_for_activity() {
  local deadline=$((SECONDS + $1)) focus
  while ((SECONDS < deadline)); do
    focus=$(timeout 10 adb shell dumpsys window | grep -F 'mCurrentFocus=' || true)
    if timeout 10 adb logcat -d -b crash | grep -F com.corbetq.dockpilot; then
      return 1
    fi
    case "$focus" in
      *"Application Not Responding: com.google.android.apps.nexuslauncher}"*)
        echo "Stopping stalled Pixel Launcher on the test AVD."
        timeout 10 adb shell am force-stop com.google.android.apps.nexuslauncher
        ;;
      *"Application Not Responding: com.corbetq.dockpilot}"*) return 1 ;;
      *"mCurrentFocus=Window"*"com.corbetq.dockpilot/android.app.NativeActivity"*)
        echo "$focus"
        return 0
        ;;
    esac
    sleep 2
  done
  echo "Timed out waiting for DockPilot. $focus" >&2
  return 124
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
adb shell wm dismiss-keyguard
# sys.boot_completed can precede the launcher's first usable frame. Give
# Android time to finish its cold boot before starting the translated APK.
sleep 15
if [[ "${1:-}" == --upgrade ]]; then
  if [[ -s "$RUNNER_TEMP/previous.apk" ]]; then
    timeout 60 adb install "$RUNNER_TEMP/previous.apk"
    adb shell pm grant com.corbetq.dockpilot android.permission.POST_NOTIFICATIONS
    uid_before=$(adb shell pm list packages -U com.corbetq.dockpilot)
    timeout 60 adb install -r "$apk"
    test "$uid_before" = "$(adb shell pm list packages -U com.corbetq.dockpilot)"
    adb shell dumpsys package com.corbetq.dockpilot | grep 'android.permission.POST_NOTIFICATIONS: granted=true'
  else
    timeout 60 adb install "$apk"
  fi
  timeout 60 adb shell am start -n com.corbetq.dockpilot/android.app.NativeActivity
  wait_for_activity 115
  sleep 5
  adb shell pidof com.corbetq.dockpilot
  adb shell dumpsys activity activities | grep -E '(mResumedActivity|topResumedActivity).*com.corbetq.dockpilot'
  exit 0
fi
timeout 60 adb install test.apk
adb shell pm grant com.corbetq.dockpilot android.permission.POST_NOTIFICATIONS
adb logcat -c
timeout 45 adb shell am start -n com.corbetq.dockpilot/android.app.NativeActivity
# A translated ARM64 first launch can outlast the system's am start -W timeout.
# The splash screen also has a live process, so wait for the real app window.
wait_for_activity 115
sleep 5
# Assert on the archived frame itself. A second, raw screencap can capture a
# different display state and its buffer layout depends on the system image.
capture_frame() {
  local dimensions
  adb exec-out screencap -p > "$1.png"
  dimensions=$(identify -format '%wx%h' "$1.png")
  [[ "$dimensions" == 1080x2340 ]] || { echo "Dimensions inattendues : $dimensions" >&2; return 1; }
  convert "$1.png" -depth 8 "rgba:$RUNNER_TEMP/$2.raw"
}
capture_frame login login
adb shell pidof com.corbetq.dockpilot
# Pixel cutouts and Android 15 navigation modes change the safe area.
# Measure the real content and active tab in this 1080 x 2340, 440 dpi AVD.
read -r top tab < <(python3 - "$RUNNER_TEMP/login.raw" <<'PYTHON'
import sys
pixels = open(sys.argv[1], "rb").read()
w, h = 1080, 2340
assert len(pixels) == w*h*4, "Invalid RGBA frame"
def rows(x, color):
    def matches(offset):
        return all(abs(a - b) <= 2 for a,b in zip(pixels[offset:offset+3], color))
    return [y for y in range(h) if matches(4 * (y*w+x))]
content = rows(5, (246,248,252))
# First launch selects the observer tab on the right.
active = rows(922, (236,242,255))
assert content, "Login background not found"
print(f"System bars: {content[0]} px top, {h-1-content[-1]} px bottom", file=sys.stderr)
assert content[0] >= 40 and content[-1] < h-20, "No reserved area for system bars"
assert len(active) > 40, "Account selector not found"
print(content[0], active[len(active)//2])
PYTHON
)
header=$((top + 82))
adb shell input tap 540 "$tab"
sleep 2
capture_frame standard-root standard
# Verify the real soft keyboard on the disposable AVD even when the runner
# reports a hardware keyboard. Do not query or submit credentials here.
adb shell settings put secure show_ime_with_hard_keyboard 1
wait_for_keyboard() {
  local deadline=$((SECONDS + 18))
  # On Android 15 the input-method service's mInputShown flag can reflect
  # only a pending request. Inspect the actual IME inset on the AVD display.
  local pattern="InsetsSource id=.* type=ime .* visible=$1 "
  until timeout 5 adb shell dumpsys window displays | grep -E "$pattern" >/dev/null; do
    if ((SECONDS >= deadline)); then
      echo "Visibilité attendue du clavier Android non atteinte ($1)." >&2
      return 1
    fi
    sleep 0.4
  done
  # A single positive frame does not catch an IME dismissed by adjustResize.
  sleep 1
  timeout 5 adb shell dumpsys window displays | grep -E "$pattern" >/dev/null
}
ip_y=$((tab + 210))
adb shell input tap 330 "$ip_y"
wait_for_keyboard true
adb shell input text "192.0.2.7"
adb exec-out screencap -p > keyboard.png
adb shell input keyevent KEYCODE_BACK
wait_for_keyboard false
# Android can dismiss the keyboard without changing egui focus. Tapping the
# same IP field again must reopen it without changing views or accounts.
adb shell input tap 330 "$ip_y"
wait_for_keyboard true
adb shell input keyevent KEYCODE_BACK
wait_for_keyboard false
adb shell input tap 810 "$header"
sleep 3
capture_frame dashboard dashboard
size=$(stat -c %s "$RUNNER_TEMP/login.raw")
test "$size" -gt 1000000
test "$size" -eq "$(stat -c %s "$RUNNER_TEMP/dashboard.raw")"
for pair in "login standard" "standard dashboard"; do
  read -r before after <<< "$pair"
  if cmp -s -i "$((size / 4))" -n "$((size / 2))" "$RUNNER_TEMP/$before.raw" "$RUNNER_TEMP/$after.raw"; then
    echo "Aucun changement entre $before et $after." >&2
    exit 1
  fi
done
adb shell pidof com.corbetq.dockpilot
adb shell dumpsys activity activities | grep -E '(mResumedActivity|topResumedActivity).*com.corbetq.dockpilot'

# In the offline demo, exercise the native foreground service and the asynchronous
# notification after leaving the activity. No SSH account or real server is used.
adb shell input tap 880 "$header"
sleep 1
adb exec-out screencap -p > dark-dashboard.png
adb shell input tap 1000 "$header"
sleep 2
adb exec-out screencap -p > settings.png
adb shell input tap 540 "$((top + 414))"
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

# Bring the existing activity back after the foreground demo service completes.
# Android may evict a background app, in which case a clean login view is valid.
timeout 45 adb shell am start --activity-reorder-to-front -n com.corbetq.dockpilot/android.app.NativeActivity
wait_for_activity 35
adb exec-out screencap -p > resumed.png
adb shell pidof com.corbetq.dockpilot
if adb logcat -d -b crash | grep -q com.corbetq.dockpilot; then exit 1; fi
