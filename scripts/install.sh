#!/bin/sh
# Install the olorin CLI (olor) from GitHub releases.
#
#   curl -fsSL https://cadumagalhaes.dev/olorin/install.sh | sh
#   sh install.sh --version v0.2.0 --dir /usr/local/bin
#
# POSIX sh only, no bashisms. Linux and macOS. Windows PowerShell users run
# install.ps1 instead.
#
# The script downloads olor-<tag>-<target>.tar.gz and SHA256SUMS.txt from the
# GitHub release, refuses to install anything unless the archive digest
# matches, and then runs `olor migrate` (idempotent; a no-op without a state
# file) so the installed binary can open an older ledger.
set -eu

usage() {
	cat <<'USAGE'
Usage: install.sh [options]

Install the olorin CLI (olor) from GitHub releases.

Options:
  --version <TAG>   release tag to install, with or without a leading "v"
                    (default: latest)
  --dir <DIR>       directory to install the binary into
                    (default: $HOME/.local/bin)
  --no-migrate      skip the post-install "olor migrate" run
  -h, --help        print this help and exit

Environment:
  OLOR_VERSION      same as --version
  OLOR_INSTALL_DIR  same as --dir
  OLOR_NO_MIGRATE   set to 1 to skip the migration
  OLOR_REPO         GitHub owner/name (default: 1cadumagalhaes/olorin)
  OLOR_GITHUB_URL   GitHub host root (default: https://github.com)
  OLOR_TARGET       force a target triple instead of detecting one

Supported targets:
  x86_64-unknown-linux-musl   aarch64-unknown-linux-musl
  x86_64-apple-darwin         aarch64-apple-darwin

Windows users: in PowerShell run install.ps1 instead.
USAGE
}

die() {
	printf 'olor-install: %s\n' "$*" >&2
	exit 1
}

# ---------------------------------------------------------------------------
# Options and environment. CLI overrides env, env overrides defaults.
# ---------------------------------------------------------------------------

version=${OLOR_VERSION:-latest}
install_dir=${OLOR_INSTALL_DIR:-}
no_migrate=0
repo=${OLOR_REPO:-1cadumagalhaes/olorin}
github_url=${OLOR_GITHUB_URL:-https://github.com}
forced_target=${OLOR_TARGET:-}

if [ "${OLOR_NO_MIGRATE:-0}" = "1" ]; then
	no_migrate=1
fi

while [ $# -gt 0 ]; do
	case $1 in
	-h | --help)
		usage
		exit 0
		;;
	--version)
		shift
		if [ $# -eq 0 ] || [ -z "${1-}" ]; then
			die "--version requires a non-empty value"
		fi
		version=$1
		;;
	--dir)
		shift
		if [ $# -eq 0 ] || [ -z "${1-}" ]; then
			die "--dir requires a non-empty value"
		fi
		install_dir=$1
		;;
	--no-migrate)
		no_migrate=1
		;;
	--)
		shift
		break
		;;
	-*)
		die "unknown option: $1 (try --help)"
		;;
	*)
		die "unexpected argument: $1 (try --help)"
		;;
	esac
	shift
done

if [ $# -gt 0 ]; then
	die "unexpected argument: $1 (try --help)"
fi

if [ -z "$install_dir" ]; then
	if [ -z "${HOME:-}" ]; then
		die "HOME is not set; pass --dir <DIR> or set OLOR_INSTALL_DIR"
	fi
	install_dir=$HOME/.local/bin
fi

while [ "$install_dir" != "/" ] && [ "${install_dir%/}" != "$install_dir" ]; do
	install_dir=${install_dir%/}
done

if ! printf '%s\n' "$repo" | LC_ALL=C grep -Eq '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$'; then
	die "invalid OLOR_REPO: $repo (expected owner/name)"
fi

while [ "${github_url%/}" != "$github_url" ]; do
	github_url=${github_url%/}
done
if [ -z "$github_url" ]; then
	die "invalid OLOR_GITHUB_URL: empty"
fi

# ---------------------------------------------------------------------------
# Version handling. Validate before any archive request is made.
# ---------------------------------------------------------------------------

normalize_version() {
	case $1 in
	v*) printf '%s' "$1" ;;
	*) printf 'v%s' "$1" ;;
	esac
}

valid_version() {
	case $1 in
	*..*) return 1 ;;
	esac
	printf '%s\n' "$1" | LC_ALL=C grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$'
}

if [ "$version" != "latest" ]; then
	requested_version=$version
	version=$(normalize_version "$requested_version")
	if ! valid_version "$version"; then
		die "invalid version: $requested_version (expected vX.Y.Z)"
	fi
fi

# ---------------------------------------------------------------------------
# Temporary workspace and cleanup.
# ---------------------------------------------------------------------------

tmp_dir=
tmp_bin=

cleanup() {
	_code=$?
	trap - EXIT HUP INT TERM
	if [ -n "$tmp_dir" ] && [ -d "$tmp_dir" ]; then
		rm -rf "$tmp_dir"
	fi
	if [ -n "$tmp_bin" ] && [ -e "$tmp_bin" ]; then
		rm -f "$tmp_bin"
	fi
	exit "$_code"
}
trap cleanup EXIT HUP INT TERM

# ---------------------------------------------------------------------------
# Platform detection.
# ---------------------------------------------------------------------------

if [ -n "$forced_target" ]; then
	target=$forced_target
	case $target in
	x86_64-unknown-linux-musl | aarch64-unknown-linux-musl | x86_64-apple-darwin | aarch64-apple-darwin) ;;
	*) die "unsupported OLOR_TARGET: $target (see --help for the supported targets)" ;;
	esac
else
	os=$(uname -s 2>/dev/null || printf 'unknown')
	machine=$(uname -m 2>/dev/null || printf 'unknown')
	case $os in
	Linux)
		case $machine in
		x86_64 | amd64) target=x86_64-unknown-linux-musl ;;
		aarch64 | arm64) target=aarch64-unknown-linux-musl ;;
		*) die "unsupported Linux architecture: $machine (build from source instead: cargo install --git https://github.com/${repo}.git --locked)" ;;
		esac
		;;
	Darwin)
		case $machine in
		arm64 | aarch64) target=aarch64-apple-darwin ;;
		x86_64)
			translated=$(sysctl -n sysctl.proc_translated 2>/dev/null || true)
			if [ "$translated" = "1" ]; then
				target=aarch64-apple-darwin
			else
				target=x86_64-apple-darwin
			fi
			;;
		*) die "unsupported macOS architecture: $machine (build from source instead: cargo install --git https://github.com/${repo}.git --locked)" ;;
		esac
		;;
	MINGW* | MSYS* | CYGWIN*)
		die "this installer does not run on Windows shells. In Windows PowerShell run:
  irm https://cadumagalhaes.dev/olorin/install.ps1 | iex"
		;;
	*)
		die "unsupported operating system: $os (this script installs Linux and macOS binaries)"
		;;
	esac
fi

# ---------------------------------------------------------------------------
# Downloader and hash tool.
# ---------------------------------------------------------------------------

if command -v curl >/dev/null 2>&1; then
	downloader=curl
elif command -v wget >/dev/null 2>&1; then
	downloader=wget
else
	die "neither curl nor wget is installed; install one of them and retry"
fi

if command -v sha256sum >/dev/null 2>&1; then
	hash_tool=sha256sum
elif command -v shasum >/dev/null 2>&1; then
	hash_tool=shasum
elif command -v openssl >/dev/null 2>&1; then
	hash_tool=openssl
else
	die "no SHA-256 tool found; install sha256sum, shasum or openssl"
fi

download() {
	# download <url> <destination>
	if [ "$downloader" = "curl" ]; then
		curl -fsSL -o "$2" "$1"
	else
		wget -q -O "$2" "$1"
	fi
}

sha256_of() {
	# sha256_of <file> -> lowercase hex digest on stdout
	case $hash_tool in
	sha256sum) LC_ALL=C sha256sum "$1" | cut -d' ' -f1 ;;
	shasum) LC_ALL=C shasum -a 256 "$1" | cut -d' ' -f1 ;;
	openssl) LC_ALL=C openssl dgst -sha256 "$1" | LC_ALL=C sed 's/^.*= *//' ;;
	esac
}

# ---------------------------------------------------------------------------
# Resolve "latest" through the releases/latest redirect.
# ---------------------------------------------------------------------------

if [ "$version" = "latest" ]; then
	latest_url=${github_url}/${repo}/releases/latest
	effective=
	if [ "$downloader" = "curl" ]; then
		effective=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$latest_url" 2>/dev/null) || effective=
		if [ -z "$effective" ]; then
			# Some servers reject HEAD; retry with GET.
			effective=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$latest_url" 2>/dev/null) || effective=
		fi
	else
		headers=$(wget -q --spider -S --max-redirect=10 "$latest_url" 2>&1) || headers=
		effective=$(printf '%s\n' "$headers" | LC_ALL=C sed -n 's/^[[:space:]]*[Ll]ocation:[[:space:]]*//p' | tail -n 1)
	fi

	effective=$(printf '%s' "$effective" | LC_ALL=C tr -d '\r')
	case $effective in
	*/releases/tag/*) version=${effective##*/releases/tag/} ;;
	*) version= ;;
	esac
	version=${version%%[?#]*}
	version=${version%/}

	if [ -z "$version" ]; then
		die "no published release found for ${repo} (${latest_url} did not redirect to a release tag).
Install from source instead:
  cargo install --git ${github_url}/${repo}.git --locked"
	fi

	version=$(normalize_version "$version")
	if ! valid_version "$version"; then
		die "invalid release tag resolved from ${latest_url}"
	fi
fi

# ---------------------------------------------------------------------------
# Download and verify.
# ---------------------------------------------------------------------------

archive=olor-${version}-${target}.tar.gz
release_url=${github_url}/${repo}/releases/download/${version}

tmp_dir=$(mktemp -d "${TMPDIR:-/tmp}/olor-install.XXXXXX") || die "cannot create a temporary directory"

if ! download "${release_url}/${archive}" "${tmp_dir}/${archive}"; then
	die "failed to download ${release_url}/${archive}"
fi
if ! download "${release_url}/SHA256SUMS.txt" "${tmp_dir}/SHA256SUMS.txt"; then
	die "failed to download ${release_url}/SHA256SUMS.txt"
fi

expected=$(LC_ALL=C awk -v want="$archive" '
	{
		line = $0
		sub(/\r$/, "", line)
		name = line
		sub(/^[0-9a-fA-F]+[[:space:]]+\*?/, "", name)
		if (name == want) {
			last = $1
		}
	}
	END {
		if (last != "") {
			print last
		}
	}
' "${tmp_dir}/SHA256SUMS.txt")

if [ -z "$expected" ]; then
	die "SHA256SUMS.txt has no entry for ${archive}; refusing to install"
fi
if ! printf '%s\n' "$expected" | LC_ALL=C grep -Eq '^[0-9a-fA-F]{64}$'; then
	die "malformed SHA-256 digest for ${archive} in SHA256SUMS.txt"
fi
expected=$(printf '%s' "$expected" | LC_ALL=C tr 'A-F' 'a-f')

actual=$(sha256_of "${tmp_dir}/${archive}")
actual=$(printf '%s' "$actual" | LC_ALL=C tr -d ' \r\n' | LC_ALL=C tr 'A-F' 'a-f')

if [ "$actual" != "$expected" ]; then
	die "SHA-256 mismatch for ${archive}
  expected: ${expected}
  actual:   ${actual}
Nothing was installed."
fi

# ---------------------------------------------------------------------------
# Extract and install atomically.
# ---------------------------------------------------------------------------

mkdir -p "${tmp_dir}/extract"
if ! tar -xzf "${tmp_dir}/${archive}" -C "${tmp_dir}/extract"; then
	die "failed to extract ${archive}"
fi

extracted=${tmp_dir}/extract/olor-${version}-${target}/olor
if [ ! -f "$extracted" ]; then
	die "${archive} does not contain olor-${version}-${target}/olor"
fi

if ! mkdir -p "$install_dir"; then
	die "cannot create ${install_dir}"
fi

tmp_bin=${install_dir}/.olor.tmp.$$
if ! cp "$extracted" "$tmp_bin"; then
	die "cannot write ${tmp_bin}"
fi
chmod 0755 "$tmp_bin"
if ! mv -f "$tmp_bin" "${install_dir}/olor"; then
	die "cannot move the binary into ${install_dir}/olor"
fi
tmp_bin=

dest=${install_dir}/olor

# ---------------------------------------------------------------------------
# Post-install migration and output.
# ---------------------------------------------------------------------------

if [ "$no_migrate" -eq 0 ]; then
	if ! "$dest" migrate; then
		die "installed olor at ${dest} but 'olor migrate' failed; run it again by hand"
	fi
fi

printf 'Installed olor to %s\n' "$dest"
if ! "$dest" --version; then
	die "installed olor at ${dest} but 'olor --version' failed"
fi

case ":${PATH:-}:" in
*":${install_dir}:"*) ;;
*)
	printf 'Add %s to your PATH to run olor from any directory, for example:\n' "$install_dir"
	printf '  export PATH="%s:$PATH"\n' "$install_dir"
	;;
esac
