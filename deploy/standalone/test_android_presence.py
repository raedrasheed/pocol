#!/usr/bin/env python3
"""Stage 4 PR C2: Android location sharing, checked on the host (no device, emulator, network or key).

- The downloader's logic, the request-id matching and the screens' decisions run on the host JVM
  (prototypes/pocol-android/hosttest, PresenceHostTest): the C1 Windows tests ported, plus the Android rules (file
  events instead of polling, status freshness, adoption versus closure, Battery Saver / Data Saver / Doze).
- The English disclosure is the engine's DISCLOSURE_EN byte for byte; the Arabic one and every shared UI text are the
  Windows wallet's (owner decisions C1 D5, C2 A8); the disclosure version agrees everywhere.
- Static rules of owner decisions C2 A3-A8: no location permission or API, no new permission (ACCESS_NETWORK_STATE
  included, which needs the owner's approval), no trust manager, hostname verifier, redirect or certificate exception,
  no test anchor in the release sources, RTL declared with the existing screens pinned left to right, the downloader
  only in the :node service, arm64-only release packaging.

The platform parts (Os publication, TLS, FileObserver, power checks, RTL screenshots) run in the emulator job
(.github/workflows/android-emulator.yml).
"""
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
APP = ROOT / "prototypes/pocol-android/app"
SRC = APP / "src/main/java/org/pocol/node"
HOST = ROOT / "prototypes/pocol-android/hosttest/org/pocol/node/PresenceHostTest.java"
RUST = ROOT / "prototypes/pocold/src/node/presence/client.rs"
WINDOWS_TEXT = ROOT / "prototypes/pocol-windows/PresenceText.cs"
PURE = ["Json.java", "PresenceText.java", "PresenceCore.java", "Replies.java", "PresenceModel.java", "PresenceTls.java"]
TLS_HOST = ROOT / "prototypes/pocol-android/hosttest/org/pocol/node/TlsHostTest.java"
SERVER = ROOT / "deploy/standalone/android_tls_test_server.py"


def rust_literal(src: str, name: str) -> str:
    m = re.search(r'pub const ' + name + r': &str = "(.*?)(?<!\\)";', src, re.S)
    assert m, name
    raw, out, i = m.group(1), [], 0
    while i < len(raw):
        c = raw[i]
        if c == "\\":
            n = raw[i + 1]
            if n == "\n":
                i += 2
                while i < len(raw) and raw[i] in " \t":
                    i += 1
                continue
            out.append({"n": "\n", '"': '"', "\\": "\\", "t": "\t"}[n])
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


def unescape(s: str) -> str:
    return re.sub(r'\\(.)', lambda x: {"n": "\n", '"': '"', "\\": "\\", "t": "\t"}[x.group(1)], s)


def java_literal(src: str, name: str) -> str:
    m = re.search(r'static final String ' + name + r' = "((?:[^"\\]|\\.)*)";', src, re.S)
    assert m, name
    return unescape(m.group(1))


def cs_literal(src: str, name: str) -> str:
    m = re.search(r'public const string ' + name + r'="((?:[^"\\]|\\.)*)";', src, re.S)
    assert m, name
    return unescape(m.group(1))


def java_texts(src: str) -> dict:
    return {k: (unescape(e), unescape(a)) for k, e, a in re.findall(r'T\.put\("([^"]+)", new String\[\]\{"((?:[^"\\]|\\.)*)", "((?:[^"\\]|\\.)*)"\}\);', src)}


def cs_texts(src: str) -> dict:
    return {k: (unescape(e), unescape(a)) for k, e, a in re.findall(r'\{"([^"]+)",new\[\]\{"((?:[^"\\]|\\.)*)","((?:[^"\\]|\\.)*)"\}\}', src)}


class HostJvm(unittest.TestCase):
    def test_downloader_request_ids_and_screens_on_the_host_jvm(self):
        if not shutil.which("javac"):
            self.skipTest("no JDK")
        with tempfile.TemporaryDirectory() as out:
            files = [str(SRC / f) for f in PURE] + [str(HOST)]
            subprocess.run(["javac", "-encoding", "UTF-8", "--release", "17", "-d", out] + files, check=True)
            r = subprocess.run(["java", "-cp", out, "org.pocol.node.PresenceHostTest"], capture_output=True, text=True, timeout=900)
            print(r.stdout)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("PASS", r.stdout)


class HostTls(unittest.TestCase):
    """PresenceTls through the JDK's HTTPS stack against the local TLS test server (test certificates made here)."""
    def test_tls_sockets_bound_the_response_and_keep_validation(self):
        if not (shutil.which("javac") and shutil.which("openssl")):
            self.skipTest("no JDK or openssl")
        import sys
        import time
        with tempfile.TemporaryDirectory() as d:
            run = lambda *a: subprocess.run(list(a), cwd=d, check=True, capture_output=True)
            run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=test CA", "-keyout", "ca.key", "-out", "ca.pem",
                "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
            for name in ("localhost", "other.example.test"):
                run("openssl", "req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=" + name, "-keyout", name + ".key", "-out", name + ".csr")
                pathlib.Path(d, name + ".ext").write_text(f"subjectAltName=DNS:{name}\nextendedKeyUsage=serverAuth\n")
                run("openssl", "x509", "-req", "-in", name + ".csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "1", "-extfile", name + ".ext", "-out", name + ".pem")
            run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
                "-keyout", "untrusted.key", "-out", "untrusted.pem")
            server = subprocess.Popen([sys.executable, "-I", str(SERVER), d, "0"], stdout=subprocess.PIPE, text=True)
            try:
                first = server.stdout.readline()
                self.assertTrue(first.startswith("serving "), first)
                ports = first.split()[1:]
                out = pathlib.Path(d, "classes")
                subprocess.run(["javac", "-encoding", "UTF-8", "--release", "17", "-d", str(out), str(SRC / "PresenceTls.java"), str(TLS_HOST)], check=True)
                env = dict(os.environ, no_proxy="localhost,127.0.0.1", NO_PROXY="localhost,127.0.0.1")
                r = subprocess.run(["java", "-Dhttps.proxyHost=", "-Dhttp.nonProxyHosts=localhost|127.0.0.1", "-cp", str(out), "org.pocol.node.TlsHostTest", *ports, str(pathlib.Path(d, "ca.pem"))],
                                   capture_output=True, text=True, timeout=300, env=env)
                print(r.stdout)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            finally:
                server.terminate(); server.wait(10); server.stdout.close()


class NativePublish(unittest.TestCase):
    """Owner decision C2 A6: the bridge's no-replace publication (bridge.c pocol_publish_noreplace) built for the host
    (glibc), with a 500 us window between the locked path's check and rename: both paths refuse every taken name; eight
    processes at once lose nothing; and with the lock compiled out the same contention does lose documents, which shows
    the lock is what enforces the exclusive-writer invariant."""
    def build_and_run(self, *defines):
        cc = shutil.which("cc")
        jdk = pathlib.Path(shutil.which("javac") or "").resolve().parents[1] if shutil.which("javac") else None
        if not cc or not jdk or not (jdk / "include/jni.h").is_file():
            self.skipTest("C compiler and JDK JNI headers required")
        with tempfile.TemporaryDirectory() as d:
            exe = pathlib.Path(d, "publish")
            subprocess.run([cc, "-Wall", "-Wextra", "-Werror", "-O1", *defines, "-I" + str(jdk / "include"), "-I" + str(jdk / "include/linux"),
                            str(APP / "src/main/cpp/bridge.c"), str(ROOT / "deploy/standalone/test_android_publish.c"), "-o", str(exe),
                            "-Wl,--unresolved-symbols=ignore-all", "-ldl"], check=True)
            work = pathlib.Path(d, "work"); work.mkdir(mode=0o700)
            return subprocess.run([str(exe), str(work)], capture_output=True, text=True, timeout=300)

    def test_both_paths_refuse_taken_names_and_lose_nothing_under_contention(self):
        r = self.build_and_run("-DPOCOL_PUBLISH_TEST_DELAY_US=500")
        print(r.stdout)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("PASS native publication", r.stdout)

    def test_without_the_lock_the_race_is_real(self):
        r = self.build_and_run("-DPOCOL_PUBLISH_TEST_DELAY_US=500", "-DPOCOL_PUBLISH_TEST_NO_LOCK")
        print(r.stdout)
        self.assertEqual(r.returncode, 0, "the unlocked variant lost nothing: the contention test would not detect a missing lock\n" + r.stdout)

    def test_the_shipped_bridge_has_no_test_switch_set(self):
        for script in ("build-android.sh", "build-android-emulator.sh"):
            text = (ROOT / "deploy/standalone" / script).read_text(encoding="utf-8")
            self.assertNotIn("POCOL_PUBLISH_TEST", text, script)


class Texts(unittest.TestCase):
    def setUp(self):
        self.rust = RUST.read_text(encoding="utf-8")
        self.java = (SRC / "PresenceText.java").read_text(encoding="utf-8")
        self.cs = WINDOWS_TEXT.read_text(encoding="utf-8")

    def test_english_disclosure_is_the_engines(self):
        engine = rust_literal(self.rust, "DISCLOSURE_EN")
        self.assertTrue(engine.startswith("Share your miner's network country"))
        self.assertEqual(java_literal(self.java, "DISCLOSURE_EN"), engine)

    def test_arabic_disclosure_is_the_windows_wallets(self):
        ar = java_literal(self.java, "DISCLOSURE_AR")
        self.assertEqual(ar, cs_literal(self.cs, "DisclosureAr"))
        self.assertEqual(ar.count("\n\n"), rust_literal(self.rust, "DISCLOSURE_EN").count("\n\n"))

    def test_disclosure_versions_agree(self):
        engine = int(re.search(r"pub const DISCLOSURE_VERSION: u64 = (\d+);", self.rust).group(1))
        android = int(re.search(r"static final int DISCLOSURE_VERSION = (\d+);", self.java).group(1))
        windows = int(re.search(r"public const int DisclosureVersion=(\d+);", self.cs).group(1))
        self.assertEqual((engine, android, windows), (engine, engine, engine))

    def test_every_windows_text_is_on_android_unchanged_and_every_text_has_both_languages(self):
        android, windows = java_texts(self.java), cs_texts(self.cs)
        self.assertGreater(len(windows), 60)
        for k, v in windows.items():
            self.assertEqual(android.get(k), v, k)
        for k, (en, ar) in android.items():
            self.assertTrue(en and ar, k)
            self.assertTrue(re.search(r"[؀-ۿ]", ar) or k == "lang", "no Arabic in " + k)


class StaticRules(unittest.TestCase):
    def setUp(self):
        self.manifest = (APP / "src/main/AndroidManifest.xml").read_text(encoding="utf-8")
        # Code only: comments may name what is deliberately not used.
        self.sources = {p.name: re.sub(r"/\*.*?\*/|//[^\n]*", "", p.read_text(encoding="utf-8"), flags=re.S) for p in SRC.glob("*.java")}
        self.all = "\n".join(self.sources.values())

    def test_no_location_and_no_new_permission(self):
        perms = re.findall(r'uses-permission android:name="([^"]+)"', self.manifest)
        self.assertEqual(sorted(perms), sorted(["android.permission.INTERNET", "android.permission.FOREGROUND_SERVICE",
                                                "android.permission.FOREGROUND_SERVICE_SPECIAL_USE", "android.permission.POST_NOTIFICATIONS",
                                                "android.permission.WAKE_LOCK", "android.permission.ACCESS_NETWORK_STATE"]))
        for banned in ["LocationManager", "FusedLocation", "ACCESS_FINE_LOCATION", "ACCESS_COARSE_LOCATION", "getLastKnownLocation",
                       "TelephonyManager", "WifiManager", "WifiInfo", "getSsid", "getBSSID", "getLinkProperties", "getTransportInfo",
                       "NetworkInfo", "getSubscriberId", "AlarmManager", "setExact", "REQUEST_IGNORE_BATTERY_OPTIMIZATIONS", "newWakeLock"]:
            for name, text in self.sources.items():
                if name == "NodeService.java" and banned == "newWakeLock":
                    continue  # the node's own wake lock (unchanged; presence adds none)
                self.assertFalse(banned in text, f"{banned} in {name}")
        self.assertNotIn("WakeLock", self.sources["PresenceCore.java"] + self.sources["PresenceAndroid.java"])
        # C2 A4: the network-state permission is read only for availability, validation and metering, in one place.
        users = sorted(n for n, t in self.sources.items() if re.search(r"getActiveNetwork|getNetworkCapabilities|registerDefaultNetworkCallback", t))
        self.assertEqual(users, ["PresenceAndroid.java"])
        caps = set(re.findall(r"NET_CAPABILITY_[A-Z_]+", self.sources["PresenceAndroid.java"]))
        self.assertEqual(caps, {"NET_CAPABILITY_INTERNET", "NET_CAPABILITY_VALIDATED", "NET_CAPABILITY_NOT_METERED"})

    def test_tls_is_never_weakened(self):
        for banned in ["X509TrustManager", "TrustManager[]", "setHostnameVerifier", "setDefaultHostnameVerifier", "ALLOW_ALL",
                       "setInstanceFollowRedirects(true)", "setFollowRedirects", "TLSv1.1", "\"TLSv1\"", "SSLv3",
                       "setDefaultSSLSocketFactory", "CookieManager", "trustAll", "insecure"]:
            self.assertFalse(banned in self.all, banned)
        https = self.sources["PresenceAndroid.java"] + self.sources["PresenceTls.java"]
        for needed in ["setInstanceFollowRedirects(false)", "setUseCaches(false)", '"User-Agent", "PoCol"', '"Accept-Encoding", "identity"',
                       'Arrays.asList("TLSv1.3", "TLSv1.2")', "CookieHandler.getDefault() != null", "new Bounded(t, MAX_RESPONSE_BYTES", "ProtocolException",
                       "DEADLINES.schedule(", "setSessionCacheSize(1)"]:
            self.assertTrue(needed in https, needed)
        self.assertNotIn("java.util.Timer", https, "the deadline must be monotonic")
        # One fresh TLS context per request (no session linking downloads): the platform's own trust and key managers.
        self.assertEqual(re.findall(r"SSLContext\.getInstance\(([^)]*)\)", self.all), ['"TLS"'])
        self.assertEqual(re.findall(r"ctx\.init\(([^)]*)\)", https), ["null, null, null"])
        self.assertNotIn("networkSecurityConfig", self.manifest)
        self.assertFalse((APP / "src/main/res/xml/network_security_config.xml").exists())
        self.assertFalse((APP / "src/debug").exists(), "the test overlay is only for -Ppocol.emulatorTest (src/emulatorTest)")
        gradle = (APP / "build.gradle").read_text(encoding="utf-8")
        self.assertIn("if (emulatorTest) sourceSets { debug { manifest.srcFile 'src/emulatorTest/AndroidManifest.xml'", gradle)
        for p in (APP / "src/main").rglob("*"):
            if p.is_file():
                self.assertNotRegex(p.name, r"\.(pem|crt|cer|der|p12|bks|jks)$", "a certificate in the release sources: " + str(p))

    def test_files_are_private_and_never_followed(self):
        a = self.sources["PresenceAndroid.java"]
        for needed in ["O_EXCL", "O_NOFOLLOW", "0600", "Os.fsync", "Native.publishNoReplace(pin.getFd()", "/proc/self/fd/", "same(Os.lstat(dir), st)",
                       "(st.st_mode & 0077) != 0", "android.os.Build.VERSION.SDK_INT >= 30"]:
            self.assertTrue(needed in a, needed)
        # Owner decision A6 (2026-12-07): no hard link (Android's SELinux refuses them), and never a rename that could
        # replace a name: publication goes through the bridge's no-replace helper only.
        for banned in ["Os.link", "Os.rename"]:
            self.assertFalse(banned in a, banned)
        bridge = (APP / "src/main/cpp/bridge.c").read_text(encoding="utf-8")
        for needed in ['dlsym(RTLD_DEFAULT, "renameat2")', "RENAME_NOREPLACE", "flock(dirfd, LOCK_EX)", "fstatat(dirfd, to, &target, AT_SYMLINK_NOFOLLOW)",
                       "renameat(dirfd, from, dirfd, to)", "plain_name(from)", "plain_name(to)"]:
            self.assertTrue(needed in bridge, needed)
        self.assertNotRegex(bridge, r"syscall\s*\(", "no raw system call: availability is established through the C library, never probed")
        self.assertNotRegex(bridge, r"\blinkat?\s*\(", "no hard link")

    def test_rtl_declared_and_existing_screens_pinned(self):
        self.assertIn('android:supportsRtl="true"', self.manifest)
        main = self.sources["MainActivity.java"]
        self.assertIn("getWindow().getDecorView().setLayoutDirection(View.LAYOUT_DIRECTION_LTR)", main)
        self.assertIn("root.setLayoutDirection(View.LAYOUT_DIRECTION_LTR)", main)
        self.assertIn("dialog.getWindow().getDecorView().setLayoutDirection(View.LAYOUT_DIRECTION_LTR)", main)
        ui = self.sources["PresenceUi.java"]
        self.assertIn("View.LAYOUT_DIRECTION_RTL", ui)

    def test_downloader_runs_in_the_node_service_only(self):
        self.assertIn('android:process=":node"', self.manifest)
        users = [n for n, t in self.sources.items() if "PresenceAndroid.create(" in t and n != "PresenceAndroid.java"]
        self.assertEqual(users, ["NodeService.java"])
        self.assertNotIn("PresenceCore.Downloader", self.sources["MainActivity.java"] + self.sources["PresenceUi.java"])
        self.assertEqual(self.manifest.count("<service"), 1, "no extra service")

    def test_release_packaging_stays_arm64_only(self):
        gradle = (APP / "build.gradle").read_text(encoding="utf-8")
        self.assertIn("minSdk 26; targetSdk 35", gradle)
        self.assertIn("abiFilters(emulatorTest ? 'x86_64' : 'arm64-v8a')", gradle)
        self.assertIn("def emulatorTest = project.hasProperty('pocol.emulatorTest')", gradle)
        self.assertIn("throw new GradleException('pocol.emulatorTest builds the debug test app only, never a release')", gradle)
        code = re.sub(r"//[^\n]*", "", gradle)
        code = re.sub(r"abiFilters\(emulatorTest \? 'x86_64' : 'arm64-v8a'\)", "", code)
        self.assertNotIn("x86_64", code, "x86_64 only through the emulator property")
        self.assertIn("JavaVersion.VERSION_17", gradle)
        build = (ROOT / "deploy/standalone/build-android.sh").read_text(encoding="utf-8")
        self.assertIn("aarch64-linux-android", build)
        self.assertNotIn("x86_64-linux-android", build)


if __name__ == "__main__":
    unittest.main()
