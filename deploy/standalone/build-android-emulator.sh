#!/usr/bin/env bash
# Stage 4 PR C2 (owner decision C2 A7): the TEST-ONLY x86_64 debug app and its instrumentation for the Android
# emulator job. Never a release: the release APK is build-android.sh's (arm64-v8a, unsigned), and Gradle refuses any
# release task with -Ppocol.emulatorTest. The engine library and the test CA go into the debug source set only
# (app/src/emulatorTest, git-ignored); the CA is generated for this run, its key stays in $1 on the build host.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
certs="${1:?usage: build-android-emulator.sh <directory for the generated test CA and server certificates>}"
: "${ANDROID_HOME:?Android SDK required}"
ndk="$ANDROID_HOME/ndk/27.2.12479018/toolchains/llvm/prebuilt/linux-x86_64/bin"
test -x "$ndk/x86_64-linux-android26-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$ndk/x86_64-linux-android26-clang"
export CC_x86_64_linux_android="$ndk/x86_64-linux-android26-clang"
export AR_x86_64_linux_android="$ndk/llvm-ar"
cargo +1.99.1 build --locked --release --lib --target x86_64-linux-android --manifest-path "$root/prototypes/pocold/Cargo.toml"
out="$root/prototypes/pocol-android/app/src/emulatorTest/jniLibs/x86_64"
mkdir -p "$out"
cp "$root/prototypes/pocold/target/x86_64-linux-android/release/libpocold.so" "$out/"
"$ndk/x86_64-linux-android26-clang" -shared -fPIC -Wall -Wextra -Werror -Wl,-soname,libpocol_bridge.so \
  "$root/prototypes/pocol-android/app/src/main/cpp/bridge.c" -L"$out" -lpocold -o "$out/libpocol_bridge.so"
# A fresh test CA, a localhost server certificate it signs, one for another host name, and an untrusted self-signed
# localhost certificate (deploy/standalone/android_tls_test_server.py serves them).
mkdir -p "$certs"
cd "$certs"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=PoCol emulator test CA' -keyout ca.key -out ca.pem \
  -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign,cRLSign' 2>/dev/null
for name in localhost other.example.test; do
  openssl req -newkey rsa:2048 -nodes -subj "/CN=$name" -keyout "$name.key" -out "$name.csr" 2>/dev/null
  printf 'subjectAltName=DNS:%s\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' "$name" > "$name.ext"
  openssl x509 -req -in "$name.csr" -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile "$name.ext" -out "$name.pem" 2>/dev/null
done
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=localhost' -addext 'subjectAltName=DNS:localhost' \
  -keyout untrusted.key -out untrusted.pem 2>/dev/null
raw="$root/prototypes/pocol-android/app/src/emulatorTest/res/raw"
mkdir -p "$raw"
cp ca.pem "$raw/pocol_test_ca.pem"
gradle --no-daemon -p "$root/prototypes/pocol-android" -Ppocol.emulatorTest assembleDebug assembleDebugAndroidTest
# The engine's presence-client tests (B3 worker: manual import refused while held, incoming/ safety) as an x86_64
# Android executable, run on the emulator by the job (Android's C library and kernel, SELinux enforcing; shell domain).
tests="$root/prototypes/pocold/target/android-engine-tests"
mkdir -p "$tests"
bin=$(cargo +1.99.1 test --locked --release --no-run --target x86_64-linux-android --test presence_client \
  --manifest-path "$root/prototypes/pocold/Cargo.toml" --message-format=json \
  | python3 -c 'import json,sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["target"]["name"] == "presence_client": print(m["executable"])' | tail -1)
test -x "$bin"
cp "$bin" "$tests/presence_client"
