#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
deploy="${here}/../deploy"
work="$(mktemp -d)"
trap 'rm -rf -- "${work}"' EXIT

OLD="RW$(printf '%054d' 0 | tr 0 A)"
NEW="RW$(printf '%054d' 0 | tr 0 B)"

failures=0
t_ok() { echo "ok   $1"; }
t_fail() { echo "FAIL $1"; failures=$((failures + 1)); }
expect_eq() {
	if [[ "$2" == "$3" ]]; then t_ok "$1"; else
		t_fail "$1"
		printf '  expected:\n%s\n  got:\n%s\n' "$2" "$3"
	fi
}

sign() {
	local file="$1" key="$2" comment="$3"
	printf 'data\n' >"${work}/${file}"
	printf '%s\n%s\n' "${key}" "${comment}" >"${work}/${file}.minisig"
}

cat >"${work}/stub.sh" <<'EOF'
minisign() {
	local key="" sig=""
	while [[ $# -gt 0 ]]; do
		case "$1" in
		-P) key="$2"; shift ;;
		-x) sig="$2"; shift ;;
		esac
		shift
	done
	[[ -n "${key}" && "$(sed -n 1p "${sig}")" == "${key}" ]] || return 1
	sed -n 2p "${sig}"
}
say() { echo "$*"; }
log_info() { echo "$*"; }
fail() { echo "refused: $*"; exit 1; }
die() { echo "refused: $*"; exit 1; }
EOF

printf '#!/bin/sh\necho "%s" >>"%s/seen"\necho "tonearm 1.0.0 (test)"\n' "\${STANDIN_AS:-root}" "${work}" >"${work}/tonearm"
chmod +x "${work}/tonearm"
mkdir -p "${work}/stubbin" "${work}/runuser-only" "${work}/nopriv"
cat >"${work}/stubbin/setpriv" <<'EOF'
#!/usr/bin/env bash
for want in --reuid=65534 --regid=65534 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs; do
	[[ " $* " == *" ${want} "* ]] || exit 97
done
while [[ $# -gt 0 && "$1" != -- ]]; do shift; done
shift
STANDIN_AS=nobody exec "$@"
EOF
cat >"${work}/runuser-only/runuser" <<'EOF'
#!/usr/bin/env bash
[[ "$1 $2 $3" == "-u nobody --" ]] || exit 97
shift 3
STANDIN_AS=nobody exec "$@"
EOF
chmod +x "${work}/stubbin/setpriv" "${work}/runuser-only/runuser"
for tool in awk env timeout; do
	ln -s "$(command -v "${tool}")" "${work}/nopriv/${tool}"
	ln -s "$(command -v "${tool}")" "${work}/runuser-only/${tool}"
done
seen() { tail -n 1 "${work}/seen" 2>/dev/null || echo none; }
fresh() { rm -f "${work}/seen"; }

linux() {
	(
		# shellcheck source=deploy/linux-setup.sh
		source "${deploy}/linux-setup.sh"
		# shellcheck source=/dev/null
		source "${work}/stub.sh"
		BIN="${work}/tonearm"
		PATH="${TOOLS-${work}/stubbin:${PATH}}"
		RELEASE_KEY="${NEW}"
		"$@"
	) 2>&1 || true
}

proxmox() {
	(
		export NO_COLOR=1
		# shellcheck source=deploy/proxmox-setup.sh
		source "${deploy}/proxmox-setup.sh"
		# shellcheck source=/dev/null
		source "${work}/stub.sh"
		printf 'untrusted comment: test\n%s\n' "${NEW}" >"${work}/minisign.pub"
		RELEASE_VERSION="${PV-}"
		PUBKEY_FILE="${work}/minisign.pub"
		"$@"
	) 2>&1 || true
}

sign a "${OLD}" "tonearm a"
sign b "${NEW}" "tonearm b"
sign c "${NEW}" "tonearm other"

for v in v0.99.0 v1.0.0-rc.1 v1.0.1 v2.0.0; do
	expect_eq "linux-setup: ${v} trusts the one release key" "${NEW}" "$(linux release_keys_for "${v}")"
	expect_eq "proxmox-setup: ${v} trusts the one release key" "${NEW}" "$(proxmox release_keys_for "${v}")"
done
for v in v0.99.0 v1.0.1; do
	expect_eq "linux-setup: the old key on ${v} is refused" \
		"refused: signature check failed for a: not signed by a release key trusted for ${v}" \
		"$(linux verify_download "${v}" "${work}" a)"
	expect_eq "linux-setup: the release key on ${v} is accepted" \
		"signature ok: b" "$(linux verify_download "${v}" "${work}" b)"
	expect_eq "proxmox-setup: the old key on ${v} is refused" \
		"refused: signature check failed for a: not signed by a release key trusted for ${v}" \
		"$(PV="${v}" proxmox verify_signature "${work}/a" a)"
	expect_eq "proxmox-setup: the release key on ${v} is accepted" \
		"signature ok: b" "$(PV="${v}" proxmox verify_signature "${work}/b" b)"
done
expect_eq "linux-setup: a signature naming another file is refused" \
	"refused: the signature of c names another file; refusing it" \
	"$(linux verify_download v1.0.1 "${work}" c)"

fresh
expect_eq "linux-setup: the installed version is read as nobody" \
	"1.0.0 nobody" "$(linux installed_version) $(seen)"
fresh
expect_eq "linux-setup: runuser is the fallback, also as nobody" \
	"1.0.0 nobody" "$(TOOLS="${work}/runuser-only" linux installed_version) $(seen)"
fresh
expect_eq "linux-setup: without setpriv or runuser the binary is not run" \
	" none" "$(TOOLS="${work}/nopriv" linux installed_version) $(seen)"

expect_eq "linux-setup: piped into bash it still runs" \
	"0" "$(bash <"${deploy}/linux-setup.sh" -s -- --help >/dev/null 2>&1; echo $?)"

[[ "${failures}" -eq 0 ]] || { echo "${failures} failure(s)"; exit 1; }
echo "all release key tests passed"
