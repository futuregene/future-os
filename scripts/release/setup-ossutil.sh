#!/usr/bin/env bash
#
# setup-ossutil.sh — install Aliyun ossutil v2 and prepare it for CI use.
#
# Downloads ossutil v2 from Aliyun's public CDN (no third-party GitHub Action),
# installs it to /usr/local/bin, and derives OSS_REGION from OSS_ENDPOINT so the
# v2 SigV4 signer has a region. Authentication itself is handled by ossutil v2's
# automatic reading of the OSS_* environment variables:
#
#   OSS_ENDPOINT            e.g. oss-cn-hangzhou.aliyuncs.com   (required)
#   OSS_ACCESS_KEY_ID       AccessKey ID                        (required)
#   OSS_ACCESS_KEY_SECRET   AccessKey Secret                    (required)
#   OSS_REGION              derived here and exported to GITHUB_ENV
#
# Supports Linux x86_64 and aarch64 GitHub-hosted runners. Bump OSSUTIL_VERSION to upgrade;
# verify the CDN URL returns 200 first (some patch versions don't exist).

set -euo pipefail

OSSUTIL_VERSION="${OSSUTIL_VERSION:-2.2.0}"
case "$(uname -m)" in
  x86_64) ossutil_arch=amd64 ;;
  aarch64|arm64) ossutil_arch=arm64 ;;
  *) echo "Unsupported ossutil runner architecture: $(uname -m)" >&2; exit 1 ;;
esac
pkg="ossutil-${OSSUTIL_VERSION}-linux-${ossutil_arch}"
url="https://gosspublic.alicdn.com/ossutil/v2/${OSSUTIL_VERSION}/${pkg}.zip"

# Self-hosted runners keep /usr/local/bin between jobs, so ossutil is usually
# already installed — reuse it instead of re-downloading every run. Only fetch
# when it's missing (fresh runner or GitHub-hosted).
if command -v ossutil >/dev/null 2>&1; then
  echo "==> ossutil already installed, skipping download"
  ossutil version
else
  echo "==> Downloading ossutil ${OSSUTIL_VERSION}"
  curl -fsSL -o /tmp/ossutil.zip "$url"
  unzip -q -o /tmp/ossutil.zip -d /tmp
  sudo mv "/tmp/${pkg}/ossutil" /usr/local/bin/ossutil
  sudo chmod +x /usr/local/bin/ossutil
  ossutil version
fi

# ossutil v2 signs requests with SigV4, which needs a region. Standard OSS
# endpoints are oss-<region>.aliyuncs.com — strip the prefix/suffix (and any
# scheme or -internal marker) to recover the region.
region="$(printf '%s' "${OSS_ENDPOINT:?OSS_ENDPOINT is required}" \
  | sed -E 's#^https?://##; s/^oss-//; s/-internal//; s/\.aliyuncs\.com$//')"
echo "==> Derived OSS_REGION=$region"
export OSS_REGION="$region"
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "OSS_REGION=$region" >>"$GITHUB_ENV"
fi

# Keep the edition flag in sync when a release tree carries one. New installs
# read https://dl.future-os.cn/license and treat any non-empty value other
# than "community" as the commercial edition.
if [ -f scripts/release/license ] && [ -n "${OSS_BUCKET:-}" ]; then
  echo "==> Publishing license flag to oss://${OSS_BUCKET}/license"
  ossutil cp -f scripts/release/license "oss://${OSS_BUCKET}/license" \
    --content-type "text/plain; charset=utf-8" \
    --cache-control "no-cache"
  ossutil stat "oss://${OSS_BUCKET}/license"
  python3 scripts/release/refresh-cdn.py "https://dl.future-os.cn/license" \
    || echo "::warning title=CDN cache refresh skipped::RefreshObjectCaches was not permitted; purge https://dl.future-os.cn/license in the Aliyun CDN console." >&2
fi
