"""Loopback OAuth providers with ephemeral RSA keys and single-use codes."""

import base64
import hashlib
import json
import secrets
import threading
import time
import urllib.parse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def encode_json(data):
    return b64(json.dumps(data, separators=(",", ":")).encode())


@contextmanager
def provider(kind):
    # Import only for W9b. No key material is serialized to disk.
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import padding, rsa

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, data, status=200, **headers):
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(json.dumps(data).encode())

        def do_GET(self):
            path = urllib.parse.urlsplit(self.path)
            if path.path in ("/.well-known/openid-configuration", "/.well-known/oauth-authorization-server"):
                return self.reply({
                    "issuer": origin, "authorization_endpoint": origin + "/authorize",
                    "token_endpoint": origin + "/token", "jwks_uri": origin + "/jwks",
                    "userinfo_endpoint": origin + "/userinfo",
                    "response_types_supported": ["code"], "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["RS256", "HS256"],
                    "token_endpoint_auth_methods_supported": ["client_secret_basic"],
                    "code_challenge_methods_supported": ["S256"],
                })
            if path.path == "/jwks":
                server.jwks_reads += 1
                n = key.public_key().public_numbers().n
                return self.reply({"keys": [{
                    "kid": server.kid, "kty": "RSA", "alg": "RS256", "use": "sig",
                    "n": b64(n.to_bytes(256, "big")), "e": "AQAB",
                }]})
            if path.path == "/authorize":
                query = dict(urllib.parse.parse_qsl(path.query))
                if query.get("fixture") == "bad PKCE":
                    query["code_challenge"] = "wrong-challenge"
                code = secrets.token_urlsafe(24)
                codes[code] = query
                state = "mismatch" if query.get("fixture") == "state" else query["state"]
                callback = query["redirect_uri"] + "?" + urllib.parse.urlencode({"code": code, "state": state})
                return self.reply({}, 302, Location=callback)
            access = self.headers.get("Authorization", "").removeprefix("Bearer ")
            profile = profiles.get(access)
            if profile is None:
                return self.reply({}, 401)
            if path.path == "/userinfo":
                claims = {"sub": profile["sub"]}
                if profile["fixture"] == "userinfo subject mismatch":
                    claims["sub"] = "another-subject"
                if profile["fixture"] == "userinfo verification for a different address":
                    claims.update(email="different@example.invalid", email_verified=True)
                if profile["fixture"] == "userinfo email fallback":
                    claims.update(email="RESTRICTED@example.invalid", email_verified=True)
                return self.reply(claims)
            if path.path == "/user":
                return self.reply({"id": 42, "login": "fixture", "email": None})
            if path.path == "/user/emails":
                emails = [
                    {"email": "secondary@example.invalid", "verified": True, "primary": False},
                    {"email": "unverified@example.invalid", "verified": False, "primary": True},
                ]
                if profile["fixture"] != "github no verified email":
                    emails.append({"email": profile["email"], "verified": True, "primary": True})
                return self.reply(emails)
            self.reply({}, 404)

        def do_POST(self):
            if self.path != "/token":
                return self.reply({}, 404)
            params = dict(urllib.parse.parse_qsl(self.rfile.read(int(self.headers["Content-Length"])).decode()))
            query = codes.pop(params.get("code"), None)
            basic = base64.b64encode(f"fixture-client:{server.secret}".encode()).decode()
            authenticated = self.headers.get("Authorization") == f"Basic {basic}" or (
                params.get("client_id") == "fixture-client" and params.get("client_secret") == server.secret
            )
            if not authenticated or query is None or query["redirect_uri"] != params.get("redirect_uri"):
                return self.reply({"error": "invalid_grant"}, 400)
            if challenge := query.get("code_challenge"):
                digest = b64(hashlib.sha256(params.get("code_verifier", "").encode()).digest())
                if challenge != digest or query.get("code_challenge_method") != "S256":
                    return self.reply({"error": "invalid_grant"}, 400)
            fixture = query.get("fixture", "")
            now = int(time.time())
            claims = {
                "iss": "http://127.0.0.1:1" if fixture == "issuer" else origin,
                "sub": "fixture-subject", "iat": now - 180 if fixture == "expired" else now,
                "aud": "wrong-client" if fixture == "audience" else "fixture-client",
                "exp": now - 120 if fixture == "expired" else now + 300,
                "email": query.get("fixture_email", "RESTRICTED@example.invalid"),
                "email_verified": fixture != "unverified email",
            }
            if query.get("nonce"):
                claims["nonce"] = "wrong-nonce" if fixture == "nonce" else query["nonce"]
            if fixture in ("missing verification", "userinfo verification for a different address"):
                del claims["email_verified"]
            if fixture in ("missing email", "userinfo email fallback"):
                del claims["email"]
            access = secrets.token_urlsafe(24)
            profiles[access] = claims | {"fixture": fixture}
            token = {"access_token": access, "token_type": "Bearer", "expires_in": 300,
                     "scope": query["scope"].replace(",", " ")}
            if kind == "oidc":
                alg = {
                    "none": "none", "symmetric": "HS256", "unadvertised algorithm": "RS384",
                }.get(fixture, "RS256")
                kid = "never-published" if fixture == "unknown key" else server.kid
                signed = encode_json({"alg": alg, "kid": kid}) + "." + encode_json(claims)
                signing_key = other_key if fixture == "signature" else key
                signature = b"" if fixture == "none" else signing_key.sign(
                    signed.encode(), padding.PKCS1v15(), hashes.SHA384() if alg == "RS384" else hashes.SHA256()
                )
                token["id_token"] = signed + "." + b64(signature)
            if fixture == "oversized token payload":
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(256 * 1024))
                self.end_headers()
                return
            if fixture == "oversized chunked token payload":
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                try:
                    for _ in range(4):
                        self.wfile.write(b"10000\r\n" + b"x" * 65536 + b"\r\n")
                    self.wfile.write(b"0\r\n\r\n")
                except (BrokenPipeError, ConnectionResetError):
                    pass
                return
            self.reply(token)

    key = rsa.generate_private_key(public_exponent=65537, key_size=2048) if kind == "oidc" else None
    other_key = rsa.generate_private_key(public_exponent=65537, key_size=2048) if key else None
    codes, profiles = {}, {}
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        server.origin = origin
        server.secret = secrets.token_urlsafe(24)
        server.kid = "fixture-key"
        server.jwks_reads = 0
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()
