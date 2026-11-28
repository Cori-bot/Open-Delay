"""F5: cryptographic updater-signature checks against a throwaway TEST key.

The key pair is generated inside each test run and never written outside a
temporary directory; the real signing key is never used or needed.
"""
import base64
import contextlib
import io
import hashlib
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest

import verify_updater_signature as v

REPOSITORY = "Cori-bot/Open-Delay"
VERSION = "0.2.0"
INSTALLER = f"Open-Delay_{VERSION}_x64-setup.exe"


def _clamped(seed: bytes) -> tuple[int, bytes]:
    digest = hashlib.sha512(seed).digest()
    scalar = int.from_bytes(digest[:32], "little")
    scalar &= (1 << 254) - 8
    scalar |= 1 << 254
    return scalar, digest[32:]


def _encode(point) -> bytes:
    x, y, z, _ = point
    zi = pow(z, v._P - 2, v._P)
    x, y = x * zi % v._P, y * zi % v._P
    return (y | ((x & 1) << 255)).to_bytes(32, "little")


def sign_for_test(seed: bytes, message: bytes) -> bytes:
    """RFC 8032 Ed25519 signing, test-only (not constant time)."""
    scalar, prefix = _clamped(seed)
    public = _encode(v._mul(scalar, v._BASE))
    r = int.from_bytes(hashlib.sha512(prefix + message).digest(), "little") % v._L
    big_r = _encode(v._mul(r, v._BASE))
    k = int.from_bytes(hashlib.sha512(big_r + public + message).digest(), "little") % v._L
    return big_r + ((r + k * scalar) % v._L).to_bytes(32, "little")


class ThrowawayKey:
    def __init__(self):
        self.seed = os.urandom(32)
        self.key_id = os.urandom(8)
        self.public = _encode(v._mul(_clamped(self.seed)[0], v._BASE))

    def tauri_pubkey(self) -> str:
        text = (f"untrusted comment: minisign public key: {self.key_id[::-1].hex().upper()}\n"
                + base64.b64encode(b"Ed" + self.key_id + self.public).decode() + "\n")
        return base64.b64encode(text.encode()).decode()

    def tauri_sig(self, data: bytes, algorithm=b"ED", trusted=f"timestamp:1\tfile:{INSTALLER}\tversion:{VERSION}") -> str:
        message = hashlib.blake2b(data, digest_size=64).digest() if algorithm == b"ED" else data
        signature = sign_for_test(self.seed, message)
        global_signature = sign_for_test(self.seed, signature + trusted.encode())
        text = "\n".join(["untrusted comment: signature from tauri secret key",
                          base64.b64encode(algorithm + self.key_id + signature).decode(),
                          "trusted comment: " + trusted, base64.b64encode(global_signature).decode(), ""])
        return base64.b64encode(text.encode()).decode()


def latest_for(sig: str, version=VERSION, url=None) -> dict:
    return {"version": version, "notes": "n", "pub_date": "2026-11-26T00:00:00Z", "platforms": {"windows-x86_64": {
        "signature": sig, "url": url or f"https://github.com/{REPOSITORY}/releases/download/v{version}/{INSTALLER}"}}}


class Ed25519Tests(unittest.TestCase):
    def test_rfc8032_vector_1(self):
        # RFC 8032 section 7.1, TEST 1 (empty message).
        seed = bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
        public = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        expected = bytes.fromhex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
                                 "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b")
        self.assertEqual(sign_for_test(seed, b""), expected)
        self.assertTrue(v.ed25519_verify(public, b"", expected))
        self.assertFalse(v.ed25519_verify(public, b"x", expected))

    def test_cross_check_with_independent_implementation(self):
        try:
            from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
            from cryptography.hazmat.primitives import serialization
        except ImportError:
            self.skipTest("cryptography not installed")
        private = Ed25519PrivateKey.generate()
        public = private.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
        message = os.urandom(100)
        self.assertTrue(v.ed25519_verify(public, message, private.sign(message)))
        self.assertFalse(v.ed25519_verify(public, message + b"!", private.sign(message)))

    def test_non_canonical_s_is_rejected(self):
        key = ThrowawayKey()
        signature = sign_for_test(key.seed, b"m")
        s = int.from_bytes(signature[32:], "little") + v._L
        self.assertFalse(v.ed25519_verify(key.public, b"m", signature[:32] + s.to_bytes(32, "little")))


class ReleaseSignatureTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.key = ThrowawayKey()
        self.data = b"MZ" + os.urandom(4096)
        self.installer = self.root / INSTALLER
        self.installer.write_bytes(self.data)
        self.signature = self.installer.with_name(INSTALLER + ".sig")
        self.sig = self.key.tauri_sig(self.data)
        self.signature.write_text(self.sig, encoding="utf-8")
        self.config = self.root / "tauri.conf.json"
        self.write_config(self.key)
        self.latest = self.root / "latest.json"
        self.latest.write_text(json.dumps(latest_for(self.sig)), encoding="utf-8")

    def write_config(self, key):
        self.config.write_text(json.dumps({"plugins": {"updater": {"pubkey": key.tauri_pubkey()}}}), encoding="utf-8")

    def verify(self):
        return v.verify_release(self.config, self.installer, self.signature, self.latest, VERSION, REPOSITORY)

    def assertRejected(self, fragment):
        with self.assertRaises(v.SignatureError) as caught:
            self.verify()
        self.assertIn(fragment, str(caught.exception))

    def test_valid_prehashed_signature_and_manifest_pass(self):
        result = self.verify()
        self.assertEqual(result["algorithm"], "ED")
        self.assertEqual(result["latest_json"], "consistent")

    def test_legacy_raw_signature_passes(self):
        self.sig = self.key.tauri_sig(self.data, algorithm=b"Ed")
        self.signature.write_text(self.sig, encoding="utf-8")
        self.latest.write_text(json.dumps(latest_for(self.sig)), encoding="utf-8")
        self.assertEqual(self.verify()["algorithm"], "Ed")

    def test_altered_installer_fails(self):
        altered = bytearray(self.data)
        altered[100] ^= 1
        self.installer.write_bytes(bytes(altered))
        self.assertRejected("Installer signature is invalid")

    def test_wrong_public_key_fails_on_key_id(self):
        self.write_config(ThrowawayKey())
        self.assertRejected("key id")

    def test_wrong_public_key_with_same_key_id_fails_cryptographically(self):
        other = ThrowawayKey()
        other.key_id = self.key.key_id
        self.write_config(other)
        self.assertRejected("Installer signature is invalid")

    def test_altered_trusted_comment_fails(self):
        lines = base64.b64decode(self.sig).decode().split("\n")
        lines[2] = lines[2].replace("timestamp:1", "timestamp:2")
        self.signature.write_text(base64.b64encode("\n".join(lines).encode()).decode(), encoding="utf-8")
        self.assertRejected("Trusted comment global signature is invalid")

    def test_signature_for_another_file_name_fails(self):
        self.sig = self.key.tauri_sig(self.data, trusted="timestamp:1\tfile:Other.exe")
        self.signature.write_text(self.sig, encoding="utf-8")
        self.latest.write_text(json.dumps(latest_for(self.sig)), encoding="utf-8")
        self.assertRejected("Other.exe")

    def test_inconsistent_latest_json_fails(self):
        cases = {
            "version": latest_for(self.sig, version="0.3.0"),
            "url": latest_for(self.sig, url=f"https://example.com/{INSTALLER}"),
            "signature differs": latest_for(self.key.tauri_sig(self.data + b"x")),
        }
        for fragment, manifest in cases.items():
            with self.subTest(fragment):
                self.latest.write_text(json.dumps(manifest), encoding="utf-8")
                self.assertRejected(fragment)
        extra = latest_for(self.sig)
        extra["platforms"]["darwin-aarch64"] = extra["platforms"]["windows-x86_64"]
        self.latest.write_text(json.dumps(extra), encoding="utf-8")
        self.assertRejected("exactly the windows-x86_64")

    def test_malformed_envelopes_fail(self):
        for content in ("not base64!", base64.b64encode(b"one line").decode(),
                        base64.b64encode(b"untrusted comment: x\n" + base64.b64encode(b"Ed" + b"\0" * 8 + b"\0" * 64) + b"\ntrusted comment: t\n" + base64.b64encode(b"\0" * 64)).decode()):
            with self.subTest(content=content[:12]):
                self.signature.write_text(content, encoding="utf-8")
                with self.assertRaises(v.SignatureError):
                    self.verify()

    def test_cli_exit_codes(self):
        args = ["--config", str(self.config), "--installer", str(self.installer), "--latest", str(self.latest),
                "--version", VERSION, "--repository", REPOSITORY]
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(v.main(args), 0)
            self.installer.write_bytes(self.data + b"tampered")
            self.assertEqual(v.main(args), 1)
        self.assertIn("FAILED", err.getvalue())

    def resign(self, trusted):
        self.sig = self.key.tauri_sig(self.data, trusted=trusted)
        self.signature.write_text(self.sig, encoding="utf-8")
        self.latest.write_text(json.dumps(latest_for(self.sig)), encoding="utf-8")

    def test_trusted_comment_must_name_the_file(self):
        # TR4: real Tauri .sig files (dist/*.sig) carry file: and version:.
        self.resign(f"timestamp:1\tversion:{VERSION}")
        self.assertRejected("file")

    def test_trusted_comment_must_name_the_version(self):
        self.resign(f"timestamp:1\tfile:{INSTALLER}")
        self.assertRejected("version")

    def test_trusted_comment_for_another_version_fails(self):
        self.resign(f"timestamp:1\tfile:{INSTALLER}\tversion:0.1.0")
        self.assertRejected("0.1.0")

    def test_cli_reports_malformed_inputs_as_failed(self):
        # TR4: unexpected shapes (TypeError, AttributeError, ...) are a FAILED verification, exit 1.
        cases = {
            "config plugins is a list": lambda: self.config.write_text('{"plugins": []}', encoding="utf-8"),
            "pubkey is a number": lambda: self.config.write_text('{"plugins": {"updater": {"pubkey": 5}}}', encoding="utf-8"),
            "latest.json is a list": lambda: self.latest.write_text("[]", encoding="utf-8"),
            "signature is not UTF-8": lambda: self.signature.write_bytes(b"\xff\xfe\x00"),
        }
        for label, corrupt in cases.items():
            with self.subTest(label):
                self.setUp()
                corrupt()
                args = ["--config", str(self.config), "--installer", str(self.installer),
                        "--latest", str(self.latest), "--version", VERSION, "--repository", REPOSITORY]
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
                    self.assertEqual(v.main(args), 1)
                self.assertIn("FAILED", err.getvalue())

    def test_platform_entry_must_be_an_object(self):
        # AGY Mineur 11: a non-object entry is a refused manifest, not an AttributeError.
        manifest = latest_for(self.sig)
        manifest["platforms"]["windows-x86_64"] = [self.sig]
        self.latest.write_text(json.dumps(manifest), encoding="utf-8")
        self.assertRejected("windows-x86_64 entry")

    def test_empty_version_is_refused_without_expected_version(self):
        # AGY Mineur 11: `version:` must name a version even when --version is not given.
        self.resign(f"timestamp:1\tfile:{INSTALLER}\tversion:")
        with self.assertRaises(v.SignatureError) as caught:
            v.verify_release(self.config, self.installer, self.signature, None, None, None)
        self.assertIn("version", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
