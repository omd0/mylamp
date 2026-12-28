#!/usr/bin/env python3
"""Minimal Let's Encrypt ACMEv2 DNS-01 client generating P-256 ECDSA certs for nostd-tls13."""

import argparse
import base64
import hashlib
import json
import os
import pathlib
import sys
import time
import urllib.error
import urllib.request

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, utils
from cryptography.x509.oid import NameOID

ACME_DIR_URL = "https://acme-v02.api.letsencrypt.org/directory"


def b64u(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def http_req(url: str, data: bytes | None = None, headers: dict | None = None):
    req = urllib.request.Request(url, data=data, headers=headers or {})
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            return resp.status, dict(resp.headers), resp.read()
    except urllib.error.HTTPError as e:
        body = e.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"HTTP {e.code} on {url}: {body}") from e


def jwk_for_p256(key: ec.EllipticCurvePrivateKey) -> dict:
    nums = key.public_key().public_numbers()
    return {
        "crv": "P-256",
        "kty": "EC",
        "x": b64u(nums.x.to_bytes(32, "big")),
        "y": b64u(nums.y.to_bytes(32, "big")),
    }


def jwk_thumbprint(jwk: dict) -> str:
    canonical = json.dumps(jwk, separators=(",", ":"), sort_keys=True).encode("utf-8")
    return b64u(hashlib.sha256(canonical).digest())


def sign_jws(
    key: ec.EllipticCurvePrivateKey,
    url: str,
    nonce: str,
    payload_obj,
    kid: str | None = None,
) -> bytes:
    protected = {"alg": "ES256", "nonce": nonce, "url": url}
    if kid:
        protected["kid"] = kid
    else:
        protected["jwk"] = jwk_for_p256(key)
    prot_b64 = b64u(json.dumps(protected, separators=(",", ":")).encode("utf-8"))
    if payload_obj is None:
        pay_b64 = ""
    else:
        pay_b64 = b64u(json.dumps(payload_obj, separators=(",", ":")).encode("utf-8"))
    signing_input = f"{prot_b64}.{pay_b64}".encode("ascii")
    der_sig = key.sign(signing_input, ec.ECDSA(hashes.SHA256()))
    r, s = utils.decode_dss_signature(der_sig)
    raw_sig = r.to_bytes(32, "big") + s.to_bytes(32, "big")
    body = {"protected": prot_b64, "payload": pay_b64, "signature": b64u(raw_sig)}
    return json.dumps(body).encode("utf-8")


class AcmeClient:
    def __init__(self, acct_key: ec.EllipticCurvePrivateKey):
        self.key = acct_key
        _, _, raw = http_req(ACME_DIR_URL)
        self.directory = json.loads(raw)
        self.nonce = self._new_nonce()
        self.kid = self._register()

    def _new_nonce(self) -> str:
        req = urllib.request.Request(self.directory["newNonce"], method="HEAD")
        with urllib.request.urlopen(req, timeout=20) as resp:
            return resp.headers["Replay-Nonce"]

    def post(self, url: str, payload, use_kid: bool = True):
        body = sign_jws(self.key, url, self.nonce, payload, self.kid if use_kid else None)
        status, headers, raw = http_req(
            url,
            data=body,
            headers={"Content-Type": "application/jose+json"},
        )
        for k, v in headers.items():
            if k.lower() == "replay-nonce":
                self.nonce = v
        return status, headers, raw

    def _register(self) -> str:
        _, headers, _ = self.post(
            self.directory["newAccount"],
            {"termsOfServiceAgreed": True},
            use_kid=False,
        )
        for k, v in headers.items():
            if k.lower() == "location":
                return v
        raise RuntimeError("Missing Location header from newAccount")


def load_or_create_p256(path: pathlib.Path) -> ec.EllipticCurvePrivateKey:
    if path.exists():
        return serialization.load_pem_private_key(path.read_bytes(), password=None)
    key = ec.generate_private_key(ec.SECP256R1())
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    os.chmod(path, 0o600)
    return key


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--domain", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--stage", choices=["start", "finalize"], required=True)
    args = parser.parse_args()

    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    state_file = out_dir / "acme-state.json"
    acct_key = load_or_create_p256(out_dir / "acme-account.key.pem")
    client = AcmeClient(acct_key)
    thumb = jwk_thumbprint(jwk_for_p256(acct_key))

    if args.stage == "start":
        _, headers, raw = client.post(
            client.directory["newOrder"],
            {"identifiers": [{"type": "dns", "value": args.domain}]},
        )
        order = json.loads(raw)
        order_url = next(v for k, v in headers.items() if k.lower() == "location")
        authz_url = order["authorizations"][0]
        _, _, araw = client.post(authz_url, None)
        authz = json.loads(araw)
        dns_chal = next(c for c in authz["challenges"] if c["type"] == "dns-01")
        key_auth = f"{dns_chal['token']}.{thumb}"
        txt_val = b64u(hashlib.sha256(key_auth.encode("ascii")).digest())
        state = {
            "domain": args.domain,
            "order_url": order_url,
            "finalize_url": order["finalize"],
            "authz_url": authz_url,
            "challenge_url": dns_chal["url"],
            "txt_name": f"_acme-challenge.{args.domain}",
            "txt_value": txt_val,
        }
        state_file.write_text(json.dumps(state, indent=2))
        print(json.dumps(state, indent=2))
        return

    # Finalize stage
    state = json.loads(state_file.read_text())
    client.post(state["challenge_url"], {})

    for _ in range(30):
        _, _, araw = client.post(state["authz_url"], None)
        authz = json.loads(araw)
        status = authz["status"]
        if status == "valid":
            break
        if status == "invalid":
            raise RuntimeError(f"Challenge failed: {json.dumps(authz, indent=2)}")
        time.sleep(2)
    else:
        raise RuntimeError("Timed out waiting for DNS-01 validation")

    srv_key = load_or_create_p256(out_dir / "le-server.key.pem")
    csr = (
        x509.CertificateSigningRequestBuilder()
        .subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, state["domain"])]))
        .add_extension(
            x509.SubjectAlternativeName([x509.DNSName(state["domain"])]),
            critical=False,
        )
        .sign(srv_key, hashes.SHA256())
    )
    csr_der = csr.public_bytes(serialization.Encoding.DER)
    client.post(state["finalize_url"], {"csr": b64u(csr_der)})

    cert_url = None
    for _ in range(30):
        _, _, oraw = client.post(state["order_url"], None)
        order = json.loads(oraw)
        if order["status"] == "valid":
            cert_url = order["certificate"]
            break
        if order["status"] == "invalid":
            raise RuntimeError(f"Order failed: {json.dumps(order, indent=2)}")
        time.sleep(2)
    if not cert_url:
        raise RuntimeError("Timed out waiting for issued certificate")

    _, _, fullchain_pem = client.post(cert_url, None)
    (out_dir / "le-fullchain.pem").write_bytes(fullchain_pem)

    certs = x509.load_pem_x509_certificates(fullchain_pem)
    if not certs:
        raise RuntimeError("No certificates returned by ACME server")
    sizes = []
    for i, c in enumerate(certs):
        der = c.public_bytes(serialization.Encoding.DER)
        (out_dir / f"le-cert-{i}.der").write_bytes(der)
        sizes.append(len(der))
    raw_scalar = srv_key.private_numbers().private_value.to_bytes(32, "big")
    (out_dir / "le-server.key.raw").write_bytes(raw_scalar)
    os.chmod(out_dir / "le-server.key.raw", 0o600)

    print(
        json.dumps(
            {
                "status": "issued",
                "domain": state["domain"],
                "not_after": str(certs[0].not_valid_after_utc),
                "chain_certs": len(certs),
                "der_sizes": sizes,
                "issuer": certs[0].issuer.rfc4514_string(),
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
