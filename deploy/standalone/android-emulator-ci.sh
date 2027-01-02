#!/usr/bin/env bash
# Stage 4 PR C2: the device part of the Android emulator job (.github/workflows/android-emulator.yml), CI
# infrastructure only. Every wait is bounded, the emulator's own output is streamed into the CI log while it starts
# and kept as evidence, and evidence is collected whatever happened before.
#
#   android-emulator-ci.sh start API   create the AVD, start the emulator, wait (bounded) for adb, boot and the
#                                      package manager; fails at once, with the emulator's output, if it exits
#   android-emulator-ci.sh run         the instrumentation (two runs) and the engine's presence_client tests, each
#                                      bounded; evidence saved first, then the same assertions as before (before them,
#                                      evidence only: the base build's "before-" and, on this PR, the "previous-" shots)
#   android-emulator-ci.sh collect     (if: always()) adb state, device properties, logcat, screenshots, the test
#                                      outputs and the emulator log; stops the emulator; never fails the job
#
# Nothing here changes what is tested: SELinux stays enforcing, no test is skipped and no assertion is relaxed.
set -uo pipefail

: "${ANDROID_HOME:?Android SDK required}"
: "${RUNNER_TEMP:?RUNNER_TEMP required}"
export PATH="$ANDROID_HOME/emulator:$ANDROID_HOME/platform-tools:$ANDROID_HOME/cmdline-tools/latest/bin:$PATH"

EVIDENCE="${POCOL_EVIDENCE:-evidence}"
DEVICE_SECONDS="${POCOL_EMU_DEVICE_SECONDS:-300}"         # the emulator registers with adb as "device"
BOOT_SECONDS="${POCOL_EMU_BOOT_SECONDS:-600}"             # sys.boot_completed
PM_SECONDS="${POCOL_EMU_PM_SECONDS:-120}"                 # the package manager answers
INSTALL_SECONDS="${POCOL_EMU_INSTALL_SECONDS:-600}"       # each adb install
INSTRUMENT_SECONDS="${POCOL_EMU_INSTRUMENT_SECONDS:-1500}" # the main instrumentation run
WIDE_SECONDS="${POCOL_EMU_WIDE_SECONDS:-600}"             # the wide-screen screenshot run
PUSH_SECONDS="${POCOL_EMU_PUSH_SECONDS:-300}"             # push the presence_client test binary
ENGINE_SECONDS="${POCOL_EMU_ENGINE_SECONDS:-480}"         # run presence_client
ADB_SECONDS=30                                            # any other single adb command
PIDFILE="$RUNNER_TEMP/emulator.pid"
# One job-local Android user and AVD directory for avdmanager and the emulator alike: on the ubuntu-24.04 runner the
# two otherwise disagree (the emulator did not list the AVD avdmanager had just created; ~/.android/avd absent).
export ANDROID_USER_HOME="$RUNNER_TEMP/android-user"
export ANDROID_AVD_HOME="$ANDROID_USER_HOME/avd"
LOG="$EVIDENCE/emulator.log"

note() { echo "[emulator-ci $(date -u +%H:%M:%S)] $*"; }
fail() { echo "::error::$*"; note "FAILED: $*"; exit 1; }
a() { timeout "$ADB_SECONDS" adb "$@"; }
emulator_pid() { cat "$PIDFILE" 2>/dev/null; }
alive() { local p; p=$(emulator_pid) && [ -n "$p" ] && kill -0 "$p" 2>/dev/null; }
device_up() { [ "$(a get-state 2>/dev/null | tr -d '\r')" = device ]; }
booted() { [ "$(a shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ]; }
pm_ready() { a shell pm path android 2>/dev/null | grep -q '^package:'; }

# New lines of the emulator's output since the last call, into the CI log.
shown=0
stream() {
  [ -f "$LOG" ] || return 0
  local n; n=$(wc -l < "$LOG")
  if [ "$n" -gt "$shown" ]; then sed -n "$((shown + 1)),${n}p" "$LOG" | sed 's/^/  emulator| /'; shown=$n; fi
}

# wait_until LABEL SECONDS COMMAND...: polls COMMAND every 5 s, streaming the emulator's output; fails at once when the
# emulator process has exited (with its exit status and output), or when SECONDS have passed.
wait_until() {
  local label=$1 seconds=$2; shift 2
  local begin=$SECONDS end=$((SECONDS + seconds)) next=$((SECONDS + 30)) st p
  note "waiting for $label (at most $seconds s)"
  while :; do
    stream
    if "$@"; then note "$label after $((SECONDS - begin)) s"; return 0; fi
    if ! alive; then
      p=$(emulator_pid); st=unknown
      if [ -n "$p" ] && wait "$p" 2>/dev/null; then st=0; else st=$?; fi
      stream
      fail "the emulator process exited (status $st) while waiting for $label; its output is above and in $LOG"
    fi
    [ "$SECONDS" -lt "$end" ] || { stream; a devices -l || true; fail "$label did not happen within $seconds s (the emulator is still running)"; }
    if [ "$SECONDS" -ge "$next" ]; then
      note "still waiting for $label: $((SECONDS - begin)) s; adb sees: $(a devices 2>&1 | tail -n +2 | tr '\n\t' '; ' || true)"
      next=$((SECONDS + 30))
    fi
    sleep 5
  done
}

start() {
  local api=${1:?API level required}
  mkdir -p "$EVIDENCE/screens"
  echo "::group::Host, KVM and emulator"
  {
    echo "api $api"; uname -a; echo "cpus $(nproc)"; free -m
    ls -l /dev/kvm 2>&1
    echo "cpu virtualisation flags (vmx/svm) on $(grep -c -E 'vmx|svm' /proc/cpuinfo) cpu(s)"
    emulator -version 2>&1 | head -n 1
    echo "emulator -accel-check:"; timeout 60 emulator -accel-check 2>&1
  } 2>&1 | tee "$EVIDENCE/host.txt"
  echo "::endgroup::"
  # Every shared library the emulator and its QEMU executables need resolves (the bundled ones through the paths the
  # launcher sets): a missing system library (libpulse.so.0 on a fresh ubuntu-24.04 runner) is named here, not later.
  local emu_dir=$ANDROID_HOME/emulator bin missing=""
  for bin in "$emu_dir/emulator" "$emu_dir/qemu/linux-x86_64/qemu-system-x86_64" "$emu_dir/qemu/linux-x86_64/qemu-system-x86_64-headless"; do
    [ -e "$bin" ] || continue
    missing+=$(LD_LIBRARY_PATH="$emu_dir/lib64:$emu_dir/lib64/qt/lib" ldd "$bin" 2>&1 | grep 'not found' | sed "s|^|$(basename "$bin"): |")
  done
  [ -z "$missing" ] || { echo "$missing" | tee "$EVIDENCE/ldd-missing.txt"; fail "the emulator has unresolved shared libraries (see above and ldd-missing.txt)"; }
  timeout 60 emulator -version > "$EVIDENCE/emulator-version.txt" 2>&1 || { cat "$EVIDENCE/emulator-version.txt"; fail "emulator -version failed"; }
  # The x86_64 emulator refuses to start without hardware acceleration (it exits in about a second with "x86_64
  # emulation currently requires hardware acceleration!"): say so instead of waiting for a device that never comes.
  [ -e /dev/kvm ] || fail "/dev/kvm does not exist on this runner: no hardware virtualisation, so the x86_64 emulator cannot start"
  { [ -r /dev/kvm ] && [ -w /dev/kvm ]; } || fail "/dev/kvm exists but is not readable and writable by $(id -un) (the udev rule did not apply): $(ls -l /dev/kvm)"

  mkdir -p "$ANDROID_AVD_HOME"
  echo no | timeout 180 avdmanager create avd -n c2 -k "system-images;android-${api};default;x86_64" --device pixel_6 --force > "$EVIDENCE/avdmanager.txt" 2>&1 \
    || { cat "$EVIDENCE/avdmanager.txt"; fail "avdmanager could not create the AVD"; }
  ls -la "$ANDROID_AVD_HOME" "$ANDROID_AVD_HOME/c2.avd" > "$EVIDENCE/avd-home.txt" 2>&1
  { [ -f "$ANDROID_AVD_HOME/c2.ini" ] && [ -f "$ANDROID_AVD_HOME/c2.avd/config.ini" ]; } \
    || { cat "$EVIDENCE/avdmanager.txt" "$EVIDENCE/avd-home.txt"; fail "avdmanager did not create c2.ini and c2.avd/config.ini in ANDROID_AVD_HOME=$ANDROID_AVD_HOME"; }
  cp "$ANDROID_AVD_HOME/c2.ini" "$EVIDENCE/avd-c2.ini"; cp "$ANDROID_AVD_HOME/c2.avd/config.ini" "$EVIDENCE/avd-config.ini"
  timeout 60 emulator -list-avds > "$EVIDENCE/avds.txt" 2>&1 || { cat "$EVIDENCE/avds.txt"; fail "emulator -list-avds failed"; }
  grep -qx c2 "$EVIDENCE/avds.txt" || { cat "$EVIDENCE/avds.txt" "$EVIDENCE/avd-home.txt"; fail "the emulator does not list the AVD c2 that avdmanager created (ANDROID_AVD_HOME=$ANDROID_AVD_HOME)"; }
  note "AVD c2 in $ANDROID_AVD_HOME, listed by the emulator"

  timeout 60 adb start-server || fail "the adb server did not start"
  note "starting the API $api emulator"
  # Below API 30 the image picks its network topology from the emulator's Wi-Fi feature (init.ranchu-net.sh reads
  # ro.kernel.qemu.wifi): Wi-Fi and cellular, which the tests turn off with svc, or else an Ethernet default network
  # on eth0 that no shell command can turn off. The feature is requested explicitly, as the image declares it
  # (advancedFeatures.ini: Wifi = on); API 30 and later keep the emulator's default.
  local features=()
  [ "$api" -ge 30 ] || features=(-feature Wifi)
  nohup emulator -avd c2 -no-window -no-audio -no-boot-anim -no-snapshot -gpu swiftshader_indirect -camera-back none -accel on "${features[@]}" > "$LOG" 2>&1 &
  echo $! > "$PIDFILE"
  echo "::group::Emulator startup"
  wait_until "the emulator to register with adb" "$DEVICE_SECONDS" device_up
  wait_until "boot completion" "$BOOT_SECONDS" booted
  wait_until "the package manager" "$PM_SECONDS" pm_ready
  stream
  echo "::endgroup::"
  local k
  for k in window_animation_scale transition_animation_scale animator_duration_scale; do
    a shell settings put global "$k" 0 || fail "settings put global $k 0 failed"
  done
  { echo "sdk $(a shell getprop ro.build.version.sdk | tr -d '\r')"; echo "selinux $(a shell getenforce | tr -d '\r')"
    echo "wifi ro.kernel.qemu.wifi=$(a shell getprop ro.kernel.qemu.wifi | tr -d '\r') ro.boot.qemu.wifi=$(a shell getprop ro.boot.qemu.wifi | tr -d '\r')"
    echo "kernel qemu parameters: $(a shell cat /proc/cmdline 2>/dev/null | tr ' ' '\n' | grep -E '^(androidboot\.)?qemu\.(wifi|hw|gles)' | tr '\n' ' ')"
    echo "interfaces: $(a shell ls /sys/class/net 2>/dev/null | tr -d '\r' | tr '\n' ' ')"; } | tee "$EVIDENCE/device.txt"
  note "emulator ready"
}

run() {
  mkdir -p "$EVIDENCE/screens"
  alive || fail "the emulator is not running (see the start step)"
  device_up || fail "adb does not see the emulator as a device"
  local tls=$RUNNER_TEMP/tls.log
  python3 deploy/standalone/android_tls_test_server.py "$RUNNER_TEMP/certs" > "$tls" 2>&1 &
  local server=$! port
  for port in 8443 8444 8445; do
    for _ in $(seq 1 30); do (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break; kill -0 "$server" 2>/dev/null || break; sleep 1; done
    (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null || { cat "$tls"; fail "the local TLS test server is not listening on $port"; }
    a reverse "tcp:$port" "tcp:$port" || fail "adb reverse $port failed"
  done
  [ ! -f "$RUNNER_TEMP/baseline-app-debug.apk" ] || baseline
  [ ! -f "$RUNNER_TEMP/previous-app-debug.apk" ] || previous
  timeout "$INSTALL_SECONDS" adb install -r prototypes/pocol-android/app/build/outputs/apk/debug/app-debug.apk || fail "installing the app failed or timed out"
  timeout "$INSTALL_SECONDS" adb install -r prototypes/pocol-android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk || fail "installing the instrumentation failed or timed out"

  # Evidence is collected before any assertion, so a failing run still uploads what it saw (review C2).
  local status=0 wide=0 engine=0 display=0 push=0
  local out=$RUNNER_TEMP/instrument.txt eng=$RUNNER_TEMP/engine-tests.txt
  note "instrumentation (at most $INSTRUMENT_SECONDS s)"
  timeout "$INSTRUMENT_SECONDS" adb shell am instrument -w -e tls 1 org.pocol.wallet.test/org.pocol.node.EmulatorTests > "$out" 2>&1 || status=$?
  [ "$status" -ne 124 ] || { echo "TIMEOUT instrumentation after $INSTRUMENT_SECONDS s" >> "$out"; a shell am force-stop org.pocol.wallet || true; }
  # The screens again at a wide (tablet landscape) window size.
  # Review C2: a failed size or density change fails the job (as under the old set -e), so phone-size screens never
  # pass as the wide run; the wide run is not started without it.
  { a shell wm size 2560x1600 && a shell wm density 320; } || display=$?
  if [ "$display" -eq 0 ]; then
    note "wide-screen instrumentation (at most $WIDE_SECONDS s)"
    timeout "$WIDE_SECONDS" adb shell am instrument -w -e screens wide org.pocol.wallet.test/org.pocol.node.EmulatorTests >> "$out" 2>&1 || wide=$?
    [ "$wide" -ne 124 ] || { echo "TIMEOUT wide-screen instrumentation after $WIDE_SECONDS s" >> "$out"; a shell am force-stop org.pocol.wallet || true; }
  else
    echo "NOT RUN wide-screen instrumentation: wm size/density failed ($display)" >> "$out"
  fi
  { a shell wm size reset && a shell wm density reset; } || { [ "$display" -ne 0 ] || display=1; }
  timeout 120 adb pull /sdcard/Android/data/org.pocol.wallet/files/screens "$EVIDENCE/" || true
  cp "$out" "$EVIDENCE/"
  # The engine's B3 worker on Android (bionic, the emulator's kernel, SELinux enforcing; shell domain): a manual
  # import refused while held and never ending the hold, and incoming/ safety.
  note "engine presence_client tests (at most $ENGINE_SECONDS s)"
  # The test binary carries debug information (tens of MB): its push has its own bound, reported separately.
  { timeout "$PUSH_SECONDS" adb push prototypes/pocold/target/android-engine-tests/presence_client /data/local/tmp/presence_client \
    && a shell chmod 755 /data/local/tmp/presence_client; } > "$eng" 2>&1 || push=$?
  if [ "$push" -eq 0 ]; then
    timeout "$ENGINE_SECONDS" adb shell "cd /data/local/tmp && TMPDIR=/data/local/tmp ./presence_client --test-threads=1 --show-output --exact a_manual_import_is_refused_while_held_and_never_ends_the_hold incoming_files_are_handled_safely garbage_in_incoming_records_no_refresh the_expired_path_and_incoming_https_files" >> "$eng" 2>&1 || engine=$?
    [ "$engine" -ne 124 ] || echo "TIMEOUT engine tests after $ENGINE_SECONDS s" >> "$eng"
  else
    echo "NOT RUN engine tests: pushing presence_client failed or timed out after $PUSH_SECONDS s (status $push)" >> "$eng"
  fi
  cp "$eng" "$EVIDENCE/"
  cp "$tls" "$EVIDENCE/tls-server.log" 2>/dev/null || true
  kill "$server" 2>/dev/null || true
  cat "$out" "$eng"
  # All assertions after the evidence: both runs exited and report their own PASS summary (a crashed run prints none,
  # and am instrument exits 0 regardless), no failure line, and the four engine tests passed.
  note "exit statuses: instrumentation $status, display size $display, wide-screen $wide, engine push $push, engine $engine (124 = timed out)"
  [ "$status" -eq 0 ] || fail "the instrumentation run ended with status $status"
  [ "$display" -eq 0 ] || fail "changing or resetting the display size or density failed (status $display)"
  [ "$wide" -eq 0 ] || fail "the wide-screen run ended with status $wide"
  [ "$push" -eq 0 ] || fail "pushing the engine test binary failed (status $push)"
  [ "$(grep -c '^PASS ' "$out")" -eq 2 ] || fail "expected two PASS summaries"
  ! grep -q -E '^FAIL |INSTRUMENTATION_FAILED|Process crashed|INSTRUMENTATION_ABORTED' "$out" || fail "the instrumentation reported a failure"
  [ "$engine" -eq 0 ] || fail "the engine tests ended with status $engine"
  grep -q 'test result: ok. 4 passed' "$eng" || fail "the four engine tests did not all pass"
  note "all emulator tests passed"
}

# Wallet UX before/after evidence (not a test): the base commit's app, screenshotted by the same instrumentation in its
# baseline mode, into evidence/before; then removed by the install of this commit's app. Never fails the job.
baseline() {
  local log=$EVIDENCE/baseline.txt st=0
  mkdir -p "$EVIDENCE/before"
  # Its own small bounds (about 11 minutes at worst), apart from the tests' limits.
  note "before screenshots on the base commit's app (evidence only, at most about 11 minutes)"
  { timeout 180 adb install -r "$RUNNER_TEMP/baseline-app-debug.apk" \
    && timeout 180 adb install -r prototypes/pocol-android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk \
    && timeout 300 adb shell am instrument -w -e baseline 1 org.pocol.wallet.test/org.pocol.node.EmulatorTests; } > "$log" 2>&1 || st=$?
  timeout 60 adb pull /sdcard/Android/data/org.pocol.wallet/files/screens "$EVIDENCE/before/" > /dev/null 2>&1 || true
  # Whatever happened, the device goes back to how the tests expect it: app stopped, screens removed, font scale 1.0.
  a shell am force-stop org.pocol.wallet > /dev/null 2>&1 || true
  a shell rm -rf /sdcard/Android/data/org.pocol.wallet/files/screens > /dev/null 2>&1 || true
  a shell settings put system font_scale 1.0 > /dev/null 2>&1 || true
  grep -q '^BASELINE ok' "$log" || echo "::warning::the before screenshots were not all taken (status $st); see baseline.txt"
}

# Owner decision 5.1 evidence (not a test): this pull request's build from before the decision, its MAX field and Review
# screenshotted by the same instrumentation in its previous mode, into evidence/previous; then removed by the install of
# this commit's app. Never fails the job; the same small bounds as the baseline.
previous() {
  local log=$EVIDENCE/previous.txt st=0
  mkdir -p "$EVIDENCE/previous"
  note "previous screenshots of the MAX field and Review before owner decision 5.1 (evidence only, at most about 11 minutes)"
  { timeout 180 adb install -r "$RUNNER_TEMP/previous-app-debug.apk" \
    && timeout 180 adb install -r prototypes/pocol-android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk \
    && timeout 300 adb shell am instrument -w -e previous 1 org.pocol.wallet.test/org.pocol.node.EmulatorTests; } > "$log" 2>&1 || st=$?
  timeout 60 adb pull /sdcard/Android/data/org.pocol.wallet/files/screens "$EVIDENCE/previous/" > /dev/null 2>&1 || true
  a shell am force-stop org.pocol.wallet > /dev/null 2>&1 || true
  a shell rm -rf /sdcard/Android/data/org.pocol.wallet/files/screens > /dev/null 2>&1 || true
  a shell settings put system font_scale 1.0 > /dev/null 2>&1 || true
  grep -q '^PREVIOUS ok' "$log" || echo "::warning::the previous screenshots were not all taken (status $st); see previous.txt"
}

collect() {
  mkdir -p "$EVIDENCE/screens"
  {
    echo "emulator process: $(alive && echo "running (pid $(emulator_pid))" || echo "not running")"
    echo "adb devices:"; a devices -l 2>&1
  } > "$EVIDENCE/adb.txt" 2>&1
  if device_up; then
    a shell getprop > "$EVIDENCE/getprop.txt" 2>&1
    a shell getenforce >> "$EVIDENCE/adb.txt" 2>&1
    timeout 120 adb logcat -d -v threadtime > "$EVIDENCE/logcat.txt" 2>&1
    timeout 60 adb logcat -d -b crash -v threadtime > "$EVIDENCE/logcat-crash.txt" 2>&1
    [ -n "$(ls -A "$EVIDENCE/screens" 2>/dev/null)" ] || timeout 120 adb pull /sdcard/Android/data/org.pocol.wallet/files/screens "$EVIDENCE/" > /dev/null 2>&1
  else
    echo "no device: logcat and screenshots unavailable" >> "$EVIDENCE/adb.txt"
  fi
  for f in instrument.txt engine-tests.txt; do [ -f "$RUNNER_TEMP/$f" ] && [ ! -f "$EVIDENCE/$f" ] && cp "$RUNNER_TEMP/$f" "$EVIDENCE/"; done
  [ -f "$RUNNER_TEMP/tls.log" ] && [ ! -f "$EVIDENCE/tls-server.log" ] && cp "$RUNNER_TEMP/tls.log" "$EVIDENCE/tls-server.log"
  timeout 10 sudo -n dmesg 2>/dev/null | grep -i -E 'kvm|oom|killed process' | tail -n 50 > "$EVIDENCE/host-dmesg.txt"
  if alive; then
    a emu kill > /dev/null 2>&1
    for _ in $(seq 1 20); do alive || break; sleep 1; done
    alive && kill "$(emulator_pid)" 2>/dev/null
  fi
  echo "::group::Emulator log (last 100 lines)"; tail -n 100 "$LOG" 2>/dev/null; echo "::endgroup::"
  echo "::group::Evidence"; ls -la "$EVIDENCE" "$EVIDENCE/screens" 2>&1; cat "$EVIDENCE/adb.txt"; echo "::endgroup::"
  return 0
}

case "${1:-}" in
  start) shift; start "$@" ;;
  run) run ;;
  collect) collect; exit 0 ;;
  *) echo "usage: $0 start API | run | collect" >&2; exit 2 ;;
esac
