#!/usr/bin/env bash

semver_valid() {
	[[ "${1#v}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$ ]]
}

semver_release() {
	[[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]
}

workspace_version() {
	awk -F'"' '/^\[/ { p = ($0 == "[workspace.package]") } p && /^version = "/ { print $2; exit }' "${1:-Cargo.toml}"
}

semver_cmp() {
	local LC_COLLATE=C
	local a="${1#v}" b="${2#v}"
	if ! semver_valid "${a}" || ! semver_valid "${b}"; then
		echo "semver_cmp: '$1' or '$2' is not a version" >&2
		return 2
	fi
	a="${a%%+*}"
	b="${b%%+*}"
	local acore="${a%%-*}" bcore="${b%%-*}" apre="" bpre=""
	[[ "${a}" == *-* ]] && apre="${a#*-}"
	[[ "${b}" == *-* ]] && bpre="${b#*-}"

	local -a an bn ap bp
	IFS=. read -r -a an <<<"${acore}"
	IFS=. read -r -a bn <<<"${bcore}"
	local i
	for i in 0 1 2; do
		if ((10#${an[i]} > 10#${bn[i]})); then
			echo 1
			return 0
		elif ((10#${an[i]} < 10#${bn[i]})); then
			echo -1
			return 0
		fi
	done

	if [[ -z "${apre}" && -z "${bpre}" ]]; then
		echo 0
		return 0
	elif [[ -z "${apre}" ]]; then
		echo 1
		return 0
	elif [[ -z "${bpre}" ]]; then
		echo -1
		return 0
	fi

	IFS=. read -r -a ap <<<"${apre}"
	IFS=. read -r -a bp <<<"${bpre}"
	local n="${#ap[@]}" x y
	((${#bp[@]} < n)) && n="${#bp[@]}"
	for ((i = 0; i < n; i++)); do
		x="${ap[i]}"
		y="${bp[i]}"
		[[ "${x}" == "${y}" ]] && continue
		if [[ "${x}" =~ ^[0-9]+$ && "${y}" =~ ^[0-9]+$ ]]; then
			if ((10#${x} > 10#${y})); then echo 1; elif ((10#${x} < 10#${y})); then echo -1; else continue; fi
		elif [[ "${x}" =~ ^[0-9]+$ ]]; then
			echo -1
		elif [[ "${y}" =~ ^[0-9]+$ ]]; then
			echo 1
		elif [[ "${x}" > "${y}" ]]; then
			echo 1
		else
			echo -1
		fi
		return 0
	done
	if ((${#ap[@]} > ${#bp[@]})); then
		echo 1
	elif ((${#ap[@]} < ${#bp[@]})); then
		echo -1
	else
		echo 0
	fi
}
