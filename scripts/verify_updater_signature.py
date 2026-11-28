"""Cryptographically verify a Tauri updater signature and its latest.json (F5).

Uses only the public key committed in desktop/tauri.conf.json: no secret, no
third-party package. Checks, in order:
  1. the minisign public key and signature envelopes (key id, algorithm);
  2. the Ed25519 signature of the installer (``ED`` = BLAKE2b-512 prehash,
     legacy ``Ed`` = raw file);
  3. the global signature binding the trusted comment to that signature, and that
     the comment names this installer (``file:``) and a version (``version:``,
     compared with --version when given);
  4. that latest.json names this version, the exact release URL of this
     installer, and carries the .sig content byte for byte.
Any mismatch raises SignatureError; the CLI then exits non-zero.

Ed25519 is the RFC 8032 verification procedure in pure Python. Verification
only handles public data, so constant-time arithmetic is not required.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
from pathlib import Path
import sys
from urllib.parse import quote


class SignatureError(ValueError):
    """The signature, key or manifest does not match the artifact."""


# --- Ed25519 verification (RFC 8032 section 5.1.7) -------------------------
_P = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493
_D = -121665 * pow(121666, _P - 2, _P) % _P
_SQRT_M1 = pow(2, (_P - 1) // 4, _P)


def _add(a, b):
    x1, y1, z1, t1 = a
    x2, y2, z2, t2 = b
    pa = (y1 - x1) * (y2 - x2) % _P
    pb = (y1 + x1) * (y2 + x2) % _P
    pc = 2 * t1 * t2 * _D % _P
    pd = 2 * z1 * z2 % _P
    e, f, g, h = pb - pa, pd - pc, pd + pc, pb + pa
    return (e * f % _P, g * h % _P, f * g % _P, e * h % _P)


def _mul(scalar, point):
    result = (0, 1, 1, 0)
    while scalar:
        if scalar & 1:
            result = _add(result, point)
        point = _add(point, point)
        scalar >>= 1
    return result


def _equal(a, b):
    return (a[0] * b[2] - b[0] * a[2]) % _P == 0 and (a[1] * b[2] - b[1] * a[2]) % _P == 0


def _decompress(data: bytes):
    if len(data) != 32:
        return None
    y = int.from_bytes(data, "little")
    sign = y >> 255
    y &= (1 << 255) - 1
    if y >= _P:
        return None
    x2 = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P) % _P
    if x2 == 0:
        if sign:
            return None
        x = 0
    else:
        x = pow(x2, (_P + 3) // 8, _P)
        if (x * x - x2) % _P:
            x = x * _SQRT_M1 % _P
        if (x * x - x2) % _P:
            return None
        if (x & 1) != sign:
            x = _P - x
    return (x, y, 1, x * y % _P)


_BASE = _decompress((4 * pow(5, _P - 2, _P) % _P).to_bytes(32, "little"))


def ed25519_verify(public_key: bytes, message: bytes, signature: bytes) -> bool:
    if len(public_key) != 32 or len(signature) != 64:
        return False
    a = _decompress(public_key)
    r = _decompress(signature[:32])
    s = int.from_bytes(signature[32:], "little")
    if a is None or r is None or s >= _L:
        return False
    k = int.from_bytes(hashlib.sha512(signature[:32] + public_key + message).digest(), "little") % _L
    return _equal(_mul(s, _BASE), _add(r, _mul(k, a)))


# --- minisign envelopes ------------------------------------------------------
def _b64(text: str, what: str) -> bytes:
    try:
        return base64.b64decode(text.strip(), validate=True)
    except ValueError as error:
        raise SignatureError(f"{what} is not valid base64") from error


def _text(blob: bytes, what: str) -> list[str]:
    try:
        return blob.decode("utf-8").splitlines()
    except UnicodeError as error:
        raise SignatureError(f"{what} is not UTF-8 minisign text") from error


def parse_public_key(tauri_pubkey: str) -> tuple[bytes, bytes]:
    """Tauri pubkey (base64 of the minisign .pub file) -> (key id, Ed25519 key)."""
    lines = _text(_b64(tauri_pubkey, "Updater public key"), "Updater public key")
    if len(lines) < 2 or not lines[0].startswith("untrusted comment:"):
        raise SignatureError("Updater public key is not a minisign public key")
    raw = _b64(lines[1], "Updater public key")
    if len(raw) != 42 or raw[:2] != b"Ed":
        raise SignatureError("Updater public key must be a 42-byte minisign Ed25519 key")
    return raw[2:10], raw[10:]


def parse_signature(sig_file_content: str) -> dict:
    """Tauri .sig (base64 of the minisign signature file) -> its fields."""
    lines = _text(_b64(sig_file_content, "Updater signature"), "Updater signature")
    if len(lines) != 4 or not lines[0].startswith("untrusted comment:") or not lines[2].startswith("trusted comment: "):
        raise SignatureError("Updater signature is not a 4-line minisign signature")
    raw = _b64(lines[1], "Updater signature")
    global_signature = _b64(lines[3], "Updater global signature")
    if len(raw) != 74 or raw[:2] not in (b"ED", b"Ed") or len(global_signature) != 64:
        raise SignatureError("Unexpected minisign signature algorithm or size")
    return {
        "algorithm": raw[:2].decode(), "key_id": raw[2:10], "signature": raw[10:],
        "trusted_comment": lines[2][len("trusted comment: "):].encode("utf-8"),
        "global_signature": global_signature,
    }


def verify_file(tauri_pubkey: str, sig_file_content: str, data: bytes) -> dict:
    key_id, public_key = parse_public_key(tauri_pubkey)
    signature = parse_signature(sig_file_content)
    if signature["key_id"] != key_id:
        raise SignatureError(
            f"Signature key id {signature['key_id'][::-1].hex().upper()} does not match "
            f"public key {key_id[::-1].hex().upper()}")
    message = hashlib.blake2b(data, digest_size=64).digest() if signature["algorithm"] == "ED" else data
    if not ed25519_verify(public_key, message, signature["signature"]):
        raise SignatureError("Installer signature is invalid for this file and public key")
    if not ed25519_verify(public_key, signature["signature"] + signature["trusted_comment"], signature["global_signature"]):
        raise SignatureError("Trusted comment global signature is invalid")
    return {"algorithm": signature["algorithm"], "key_id": key_id[::-1].hex().upper(),
            "trusted_comment": signature["trusted_comment"].decode("utf-8")}


def verify_manifest(latest: dict, version: str, repository: str, installer_name: str, sig_file_content: str) -> None:
    if latest.get("version") != version:
        raise SignatureError(f"latest.json version {latest.get('version')!r} is not {version!r}")
    platforms = latest.get("platforms")
    if not isinstance(platforms, dict) or set(platforms) != {"windows-x86_64"}:
        raise SignatureError("latest.json must describe exactly the windows-x86_64 platform")
    entry = platforms["windows-x86_64"]
    if not isinstance(entry, dict):
        raise SignatureError("latest.json windows-x86_64 entry must be an object")
    expected_url = f"https://github.com/{repository}/releases/download/v{version}/{quote(installer_name)}"
    if entry.get("url") != expected_url:
        raise SignatureError(f"latest.json url {entry.get('url')!r} is not {expected_url!r}")
    if entry.get("signature") != sig_file_content.strip():
        raise SignatureError("latest.json signature differs from the detached .sig file")


def verify_release(config: Path, installer: Path, signature: Path, latest: Path | None,
                   version: str | None, repository: str | None) -> dict:
    pubkey = json.loads(config.read_text(encoding="utf-8"))["plugins"]["updater"]["pubkey"]
    sig_content = signature.read_text(encoding="utf-8")
    result = verify_file(pubkey, sig_content, installer.read_bytes())
    # Tauri records the signed file name in the (now authenticated) trusted comment.
    # Tauri .sig files (dist/*.sig) carry both `file:` and `version:`: a signature that does not
    # name its file and version is not bound to this release and is refused.
    fields = dict(part.split(":", 1) for part in result["trusted_comment"].split("\t") if ":" in part)
    if "file" not in fields:
        raise SignatureError("Trusted comment does not name the signed file")
    if fields["file"] != installer.name:
        raise SignatureError(f"Signature was made for {fields['file']!r}, not {installer.name!r}")
    if not fields.get("version"):
        raise SignatureError("Trusted comment does not name the signed version")
    if version and fields["version"] != version:
        raise SignatureError(f"Signature was made for version {fields['version']!r}, not {version!r}")
    if latest is not None:
        if not version or not repository:
            raise SignatureError("Verifying latest.json requires the version and repository")
        verify_manifest(json.loads(latest.read_text(encoding="utf-8")), version, repository, installer.name, sig_content)
        result["latest_json"] = "consistent"
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--config", type=Path, default=Path("desktop/tauri.conf.json"))
    parser.add_argument("--installer", type=Path, required=True)
    parser.add_argument("--signature", type=Path, help="defaults to <installer>.sig")
    parser.add_argument("--latest", type=Path, help="latest.json to cross-check")
    parser.add_argument("--version")
    parser.add_argument("--repository")
    args = parser.parse_args(argv)
    signature = args.signature or args.installer.with_name(args.installer.name + ".sig")
    try:
        result = verify_release(args.config, args.installer, signature, args.latest, args.version, args.repository)
    # Any malformed input (wrong JSON shape, non-UTF-8 file, ...) is a failed verification.
    except (SignatureError, OSError, ValueError, TypeError, AttributeError, UnicodeDecodeError, KeyError) as error:
        print(f"Updater signature verification FAILED: {error}", file=sys.stderr)
        return 1
    print(json.dumps({"verified": args.installer.name, **result}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
