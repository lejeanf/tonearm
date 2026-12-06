#!/usr/bin/env bash
# Tests is_cuemix_url (deploy/lib/common.sh): the installer must accept exactly the room
# addresses the server accepts, or the service refuses to start with a config the installer
# wrote. Keep in step with tonearm_proto::validate::cuemix_url_syntax.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# common.sh's exit trap reads WORKDIR.
export WORKDIR=""
# shellcheck source-path=SCRIPTDIR source=../deploy/lib/common.sh
source "${here}/../deploy/lib/common.sh"

failures=0
long="$(printf 'a%.0s' $(seq 64))"

for url in http://192.0.2.20:8080 http://a.example.lan http://A-b.c 'http://[::1]:80' \
  'http://[fd00::1]' 'http://[2001:db8::1]:8080/' HTTP://x.y/ http://localhost; do
  is_cuemix_url "${url}" || { echo "FAIL: should be accepted: ${url}"; failures=$((failures + 1)); }
done
for url in http://-a.example http://a-.example http://a..b http://.a http://a. "http://${long}.x" \
  https://x http://x/p http://x:0 http://x:70000 'http://[::1' 'http://[1:2:3]' 'http://[zz::1]' \
  'http://[1::2::3]' 'http://[:::1]' http://a@b http://a:b:c http://; do
  ! is_cuemix_url "${url}" || { echo "FAIL: should be refused: ${url}"; failures=$((failures + 1)); }
done

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} case(s) failed"
  exit 1
fi
echo "all cases passed"
