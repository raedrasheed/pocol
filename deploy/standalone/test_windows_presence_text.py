#!/usr/bin/env python3
"""Stage 4 PR C1 (owner decision D5): the Windows wallet presents exactly the engine's approved disclosure.

- The English disclosure in prototypes/pocol-windows/PresenceText.cs equals DISCLOSURE_EN of the engine
  (prototypes/pocold/src/node/presence/client.rs) byte for byte.
- The disclosure version is the same in the engine and in both places the app uses it.
- The Arabic disclosure has as many paragraphs as the English one, and every UI string has an English and an
  Arabic text.
"""
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
RUST = ROOT / "prototypes/pocold/src/node/presence/client.rs"
TEXT = ROOT / "prototypes/pocol-windows/PresenceText.cs"
DOWNLOADER = ROOT / "prototypes/pocol-windows/PresenceDownloader.cs"


def rust_literal(src: str, name: str) -> str:
    m = re.search(r'pub const ' + name + r': &str = "(.*?)(?<!\\)";', src, re.S)
    assert m, name
    raw = m.group(1)
    out, i = [], 0
    while i < len(raw):
        c = raw[i]
        if c == "\\":
            n = raw[i + 1]
            if n == "\n":  # line continuation: skip the newline and the next line's leading whitespace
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


def cs_literal(src: str, name: str) -> str:
    m = re.search(r'public const string ' + name + r'="((?:[^"\\]|\\.)*)";', src, re.S)
    assert m, name
    return re.sub(r'\\(.)', lambda x: {"n": "\n", '"': '"', "\\": "\\", "t": "\t"}[x.group(1)], m.group(1))


class WindowsPresenceText(unittest.TestCase):
    def setUp(self):
        self.rust = RUST.read_text(encoding="utf-8")
        self.text = TEXT.read_text(encoding="utf-8")

    def test_english_disclosure_is_the_engines(self):
        engine = rust_literal(self.rust, "DISCLOSURE_EN")
        app = cs_literal(self.text, "DisclosureEn")
        self.assertTrue(engine.startswith("Share your miner's network country"))
        self.assertEqual(app, engine)

    def test_disclosure_versions_agree(self):
        engine = int(re.search(r"pub const DISCLOSURE_VERSION: u64 = (\d+);", self.rust).group(1))
        app = int(re.search(r"public const int DisclosureVersion=(\d+);", self.text).group(1))
        files = int(re.search(r"public const int DisclosureVersion=(\d+);", DOWNLOADER.read_text(encoding="utf-8")).group(1))
        self.assertEqual((engine, app, files), (1, 1, 1))

    def test_arabic_disclosure_and_strings(self):
        en = cs_literal(self.text, "DisclosureEn").split("\n\n")
        ar = cs_literal(self.text, "DisclosureAr").split("\n\n")
        self.assertEqual(len(ar), len(en))
        self.assertTrue(all(re.search("[؀-ۿ]", p) for p in ar))
        rows = re.findall(r'\{"([a-z.\-]+)",new\[\]\{"((?:[^"\\]|\\.)*)","((?:[^"\\]|\\.)*)"\}\}', self.text)
        self.assertGreater(len(rows), 60)
        for key, e, a in rows:
            self.assertTrue(e.strip() and a.strip(), key)
            if key not in ("lang",):
                self.assertTrue(re.search("[؀-ۿ]", a), key)
        self.assertEqual(len({k for k, _, _ in rows}), len(rows), "duplicate keys")


if __name__ == "__main__":
    unittest.main()
