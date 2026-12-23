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
ct_exists() { [[ -n "${CT_STATE-}" ]]; }
pct() {
	case "$1" in
	status) echo "status: ${CT_STATE}" ;;
	exec)
		shift 3
		[[ -n "${CT_FAIL-}" ]] && return 1
		if [[ "$1" == sh ]]; then
			[[ -n "${CT_ODD-}" ]] && { echo "${CT_ODD}"; return 0; }
			[[ -n "${CT_VERSION-}" ]] && echo yes || echo no
			return 0
		fi
		local -a args=()
		local a
		for a in "$@"; do
			case "${a}" in
			setpriv) args+=("${work}/stubbin/setpriv") ;;
			/usr/local/bin/tonearm) args+=("${work}/tonearm-${CT_VERSION}") ;;
			*) args+=("${a}") ;;
			esac
		done
		"${args[@]}"
		;;
	esac
}
EOF
for v in 0.1.12 0.1.13 1.0.0 garbage; do
	printf '#!/bin/sh\necho "%s" >>"%s/seen"\necho "tonearm %s (test)"\n' "\${STANDIN_AS:-root}" "${work}" "${v}" >"${work}/tonearm-${v}"
	chmod +x "${work}/tonearm-${v}"
done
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
		BIN="${work}/tonearm-${INSTALLED-none}"
		PATH="${TOOLS-${work}/stubbin:${PATH}}"
		RELEASE_KEY="${OLD}"
		RELEASE_KEY_NEXT="${NEXT_KEY-${NEW}}"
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
		printf 'untrusted comment: test\n%s\n' "${OLD}" >"${work}/minisign.pub"
		printf 'untrusted comment: test\n%s\n' "${NEXT_KEY-${NEW}}" >"${work}/minisign-next.pub"
		RELEASE_VERSION="${PV-}"
		CTID="${CT-}"
		PUBKEY_FILE="${work}/minisign.pub"
		PUBKEY_NEXT_FILE="${work}/minisign-next.pub"
		"$@"
	) 2>&1 || true
}

for v in v0.1.13 0.1.13 v0.99.0-rc.1; do
	expect_eq "linux-setup: ${v} trusts the next key, then the current one" \
		"${NEW}
${OLD}" "$(linux release_keys_for "${v}")"
done
for v in v1.0.0 v1.0.0-rc.1 v2.0.0 v01.0.0 v0.1 ""; do
	expect_eq "linux-setup: '${v}' trusts only the next key" "${NEW}" "$(linux release_keys_for "${v}")"
done
expect_eq "linux-setup: without a next key, 0.x trusts the current key" \
	"${OLD}" "$(NEXT_KEY="" linux release_keys_for v0.1.13)"
expect_eq "linux-setup: without a next key, 1.0.0 trusts nothing" \
	"" "$(NEXT_KEY="" linux release_keys_for v1.0.0)"

sign a "${OLD}" "tonearm a"
sign b "${NEW}" "tonearm b"
sign c "${NEW}" "tonearm other"
expect_eq "linux-setup: current key on v0.1.13 is accepted" \
	"signature ok: a" "$(linux verify_download v0.1.13 "${work}" a)"
expect_eq "linux-setup: next key on v0.1.14 is accepted" \
	"signature ok: b" "$(linux verify_download v0.1.14 "${work}" b)"
expect_eq "linux-setup: next key on v1.0.0 is accepted" \
	"signature ok: b" "$(linux verify_download v1.0.0 "${work}" b)"
expect_eq "linux-setup: current key on v1.0.0 is refused" \
	"refused: signature check failed for a: not signed by a release key trusted for v1.0.0" \
	"$(linux verify_download v1.0.0 "${work}" a)"
expect_eq "linux-setup: current key on v1.0.0-rc.1 is refused" \
	"refused: signature check failed for a: not signed by a release key trusted for v1.0.0-rc.1" \
	"$(linux verify_download v1.0.0-rc.1 "${work}" a)"
expect_eq "linux-setup: a signature naming another file is refused" \
	"refused: the signature of c names another file; refusing it" \
	"$(linux verify_download v1.0.0 "${work}" c)"
expect_eq "linux-setup: without a next key, next-signed v1.0.0 is refused" \
	"refused: signature check failed for b: not signed by a release key trusted for v1.0.0" \
	"$(NEXT_KEY="" linux verify_download v1.0.0 "${work}" b)"

expect_eq "proxmox-setup: v0.1.13 trusts the next key, then the current one" \
	"${NEW}
${OLD}" "$(proxmox release_keys_for v0.1.13)"
expect_eq "proxmox-setup: v1.0.0-rc.1 trusts only the next key" \
	"${NEW}" "$(proxmox release_keys_for v1.0.0-rc.1)"
expect_eq "proxmox-setup: current key on v0.1.13 is accepted" \
	"signature ok: a" "$(PV=v0.1.13 proxmox verify_signature "${work}/a" a)"
expect_eq "proxmox-setup: next key on v1.0.0 is accepted" \
	"signature ok: b" "$(PV=v1.0.0 proxmox verify_signature "${work}/b" b)"
expect_eq "proxmox-setup: current key on v1.0.0 is refused" \
	"refused: signature check failed for a: not signed by a release key trusted for v1.0.0" \
	"$(PV=v1.0.0 proxmox verify_signature "${work}/a" a)"
expect_eq "proxmox-setup: without a next key, 1.0.0 trusts nothing" \
	"" "$(NEXT_KEY="" proxmox release_keys_for v1.0.0)"

expect_eq "linux-setup: 1.0.0 installed, v0.99.0 trusts only the next key" \
	"${NEW}" "$(INSTALLED=1.0.0 linux release_keys_for v0.99.0)"
expect_eq "linux-setup: 1.0.0 installed, current key on v0.99.0 is refused" \
	"refused: signature check failed for a: not signed by a release key trusted for v0.99.0" \
	"$(INSTALLED=1.0.0 linux verify_download v0.99.0 "${work}" a)"
expect_eq "linux-setup: 0.1.13 installed, v0.99.0 trusts both keys" \
	"${NEW}
${OLD}" "$(INSTALLED=0.1.13 linux release_keys_for v0.99.0)"
expect_eq "linux-setup: an installed version it cannot read trusts only the next key" \
	"${NEW}" "$(INSTALLED=garbage linux release_keys_for v0.1.13)"
expect_eq "proxmox-setup: container on 1.0.0, v0.99.0 trusts only the next key" \
	"${NEW}" "$(CT=101 CT_STATE=running CT_VERSION=1.0.0 proxmox release_keys_for v0.99.0)"
expect_eq "proxmox-setup: container on 1.0.0, current key on v0.99.0 is refused" \
	"refused: signature check failed for a: not signed by a release key trusted for v0.99.0" \
	"$(CT=101 CT_STATE=running CT_VERSION=1.0.0 PV=v0.99.0 proxmox verify_signature "${work}/a" a)"
expect_eq "proxmox-setup: container on 0.1.12, v0.1.13 trusts both keys" \
	"${NEW}
${OLD}" "$(CT=101 CT_STATE=running CT_VERSION=0.1.12 proxmox release_keys_for v0.1.13)"
expect_eq "proxmox-setup: container without Tonearm, v0.1.13 trusts both keys" \
	"${NEW}
${OLD}" "$(CT=101 CT_STATE=running CT_VERSION="" proxmox release_keys_for v0.1.13)"
expect_eq "proxmox-setup: a failed 'is Tonearm there' check trusts only the next key" \
	"${NEW}" "$(CT=101 CT_STATE=running CT_VERSION=0.1.12 CT_FAIL=1 proxmox release_keys_for v0.1.13)"
expect_eq "proxmox-setup: an unexpected 'is Tonearm there' answer trusts only the next key" \
	"${NEW}" "$(CT=101 CT_STATE=running CT_VERSION=0.1.12 CT_ODD=maybe proxmox release_keys_for v0.1.13)"
expect_eq "proxmox-setup: stopped container, v0.1.13 trusts only the next key" \
	"${NEW}" "$(CT=101 CT_STATE=stopped CT_VERSION=0.1.12 proxmox release_keys_for v0.1.13)"

fresh
expect_eq "linux-setup: the installed version is read as nobody" \
	"0.1.13 nobody" "$(INSTALLED=0.1.13 linux installed_version) $(seen)"
fresh
expect_eq "linux-setup: runuser is the fallback, also as nobody" \
	"0.1.13 nobody" "$(TOOLS="${work}/runuser-only" INSTALLED=0.1.13 linux installed_version) $(seen)"
fresh
expect_eq "linux-setup: without setpriv or runuser the binary is not run and only the next key is trusted" \
	"${NEW} none" "$(TOOLS="${work}/nopriv" INSTALLED=0.1.13 linux release_keys_for v0.1.13) $(seen)"
fresh
expect_eq "proxmox-setup: the container's version is read as nobody" \
	"${NEW}
${OLD} nobody" "$(CT=101 CT_STATE=running CT_VERSION=0.1.12 proxmox release_keys_for v0.1.13) $(seen)"

expect_eq "linux-setup: piped into bash it still runs" \
	"0" "$(bash <"${deploy}/linux-setup.sh" -s -- --help >/dev/null 2>&1; echo $?)"

[[ "${failures}" -eq 0 ]] || { echo "${failures} failure(s)"; exit 1; }
echo "all release key tests passed"
