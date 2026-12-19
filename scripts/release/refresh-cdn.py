#!/usr/bin/env python3
"""Refresh Aliyun CDN cache for URLs using the CI OSS credentials.

The release workflows already export OSS_ACCESS_KEY_ID / OSS_ACCESS_KEY_SECRET.
This helper signs the CDN RefreshObjectCaches RPC request with those credentials
so updates to small root objects such as /license go live immediately instead of
waiting for the edge cache TTL.
"""

import base64
import datetime
import hashlib
import hmac
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid


def pct(value: str) -> str:
    return urllib.parse.quote(str(value), safe="-_.~")


def refresh(url: str, akid: str, aksecret: str) -> None:
    params = {
        "Format": "JSON",
        "Version": "2018-05-10",
        "AccessKeyId": akid,
        "SignatureMethod": "HMAC-SHA1",
        "SignatureVersion": "1.0",
        "SignatureNonce": uuid.uuid4().hex,
        "Timestamp": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "Action": "RefreshObjectCaches",
        "ObjectPath": url,
        "ObjectType": "File",
        "Force": "true",
    }
    canonical = "&".join(f"{pct(k)}={pct(params[k])}" for k in sorted(params))
    string_to_sign = "GET&%2F&" + pct(canonical)
    signature = base64.b64encode(
        hmac.new((aksecret + "&").encode(), string_to_sign.encode(), hashlib.sha1).digest()
    ).decode()
    request_url = "https://cdn.aliyuncs.com/?" + canonical + "&Signature=" + pct(signature)
    try:
        with urllib.request.urlopen(request_url, timeout=30) as response:
            body = response.read().decode()
            print(f"==> CDN refresh {url}: HTTP {response.status} {body[:500]}")
    except urllib.error.HTTPError as exc:
        body = exc.read().decode()
        raise SystemExit(f"CDN refresh failed for {url}: HTTP {exc.code} {body[:1000]}")


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(f"usage: {sys.argv[0]} URL [URL ...]")
    akid = os.environ.get("OSS_ACCESS_KEY_ID") or os.environ.get("ALIBABA_CLOUD_ACCESS_KEY_ID")
    aksecret = os.environ.get("OSS_ACCESS_KEY_SECRET") or os.environ.get("ALIBABA_CLOUD_ACCESS_KEY_SECRET")
    if not akid or not aksecret:
        raise SystemExit("OSS_ACCESS_KEY_ID / OSS_ACCESS_KEY_SECRET are required")
    for url in sys.argv[1:]:
        refresh(url, akid, aksecret)


if __name__ == "__main__":
    main()
