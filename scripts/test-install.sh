#!/bin/sh
# Hermetic self-test for scripts/install.sh.
#
#   sh scripts/test-install.sh
#
# No network access: a throwaway Python 3 server on 127.0.0.1 serves a fake
# GitHub release layout (releases/latest -> releases/tag/v0.2.0, a real tarball
# and SHA256SUMS.txt), so redirect resolution, checksum verification, atomic
# replacement and the migration hook are all exercised for real.
#
# Every scratch file lives under a single mktemp directory that the trap below
# removes on EXIT, HUP, INT and TERM.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
installer=$root/scripts/install.sh
ps1=$root/scripts/install.ps1
self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")

work=$(mktemp -d "${TMPDIR:-/tmp}/olor-install-test.XXXXXX")
server_pid=
passes=0
skips=0

cleanup() {
	_code=$?
	trap - EXIT HUP INT TERM
	if [ -n "$server_pid" ]; then
		kill "$server_pid" 2>/dev/null || true
		wait "$server_pid" 2>/dev/null || true
	fi
	rm -rf "$work"
	exit "$_code"
}
trap cleanup EXIT HUP INT TERM

fail() {
	printf 'FAIL: %s\n' "$1" >&2
	exit 1
}

pass() {
	passes=$((passes + 1))
	printf 'ok %d - %s\n' "$passes" "$1"
}

skip() {
	skips=$((skips + 1))
	printf 'skip - %s\n' "$1"
}

# ---------------------------------------------------------------------------
# Static byte checks.
# ---------------------------------------------------------------------------

check_bytes() {
	_file=$1
	_bad=$(LC_ALL=C tr -d '\011\012' <"$_file" | LC_ALL=C tr -d '\040-\176' | wc -c | tr -d ' ')
	if [ "$_bad" != "0" ]; then
		fail "$_file has $_bad byte(s) outside TAB, LF and 0x20-0x7E"
	fi
	_cr=$(LC_ALL=C tr -dc '\015' <"$_file" | wc -c | tr -d ' ')
	if [ "$_cr" != "0" ]; then
		fail "$_file has $_cr CR byte(s); LF line endings only"
	fi
}

check_no_bashisms() {
	_file=$1
	# The bracket tricks keep these patterns from matching their own text.
	if LC_ALL=C grep -nE '\[\[ |p[i]pefail|<[<]<|l[o]cal[[:space:]]|f[u]nction[[:space:]]|e[c]ho -e' "$_file" >"$work/bashisms.txt" 2>&1; then
		fail "$_file looks like bash, not POSIX sh: $(head -n 3 "$work/bashisms.txt")"
	fi
}

# ---------------------------------------------------------------------------
# Fixture.
# ---------------------------------------------------------------------------

hash_tool=
if command -v sha256sum >/dev/null 2>&1; then
	hash_tool=sha256sum
elif command -v shasum >/dev/null 2>&1; then
	hash_tool=shasum
elif command -v openssl >/dev/null 2>&1; then
	hash_tool=openssl
else
	fail "no SHA-256 tool found; install sha256sum, shasum or openssl"
fi

hash_of() {
	case $hash_tool in
	sha256sum) LC_ALL=C sha256sum "$1" | cut -d' ' -f1 ;;
	shasum) LC_ALL=C shasum -a 256 "$1" | cut -d' ' -f1 ;;
	openssl) LC_ALL=C openssl dgst -sha256 "$1" | LC_ALL=C sed 's/^.*= *//' ;;
	esac
}

mode_of() {
	if stat -c '%a' "$1" >/dev/null 2>&1; then
		stat -c '%a' "$1"
	else
		stat -f '%Lp' "$1"
	fi
}

detect_target() {
	_os=$(uname -s)
	_machine=$(uname -m)
	case $_os in
	Linux)
		case $_machine in
		x86_64 | amd64) printf '%s' x86_64-unknown-linux-musl ;;
		aarch64 | arm64) printf '%s' aarch64-unknown-linux-musl ;;
		*) printf '%s' '' ;;
		esac
		;;
	Darwin)
		case $_machine in
		arm64 | aarch64) printf '%s' aarch64-apple-darwin ;;
		x86_64) printf '%s' x86_64-apple-darwin ;;
		*) printf '%s' '' ;;
		esac
		;;
	*) printf '%s' '' ;;
	esac
}

target=$(detect_target)
if [ -z "$target" ]; then
	fail "scripts/install.sh does not support this host ($(uname -s) $(uname -m)); run this test on Linux or macOS"
fi
if ! command -v python3 >/dev/null 2>&1; then
	fail "python3 is required to serve the fixture over HTTP"
fi

home=$work/home
mkdir -p "$home"
www=$work/www
repo_path=$www/1cadumagalhaes/olorin
dl=$repo_path/releases/download/v0.2.0
mkdir -p "$dl" "$repo_path/releases/tag" "$work/build"
printf '<html>olor v0.2.0</html>\n' >"$repo_path/releases/tag/v0.2.0"
: >"$work/requests.log"

make_stub() {
	_path=$1
	_label=$2
	cat >"$_path" <<EOF
#!/bin/sh
case "\${1-}" in
--version|version)
	printf '%s\n' '$_label'
	exit 0
	;;
migrate)
	if [ "\${TEST_MIGRATE_FAIL:-0}" = "1" ]; then
		exit 6
	fi
	if [ -n "\${TEST_MIGRATE_MARKER:-}" ]; then
		: >"\${TEST_MIGRATE_MARKER}"
	fi
	exit 0
	;;
esac
exit 0
EOF
	chmod 0755 "$_path"
}

make_pkg() {
	_tag=$1
	_label=$2
	_build=$work/build/olor-$_tag-$target
	rm -rf "$_build"
	mkdir -p "$_build"
	make_stub "$_build/olor" "$_label"
	tar -czf "$dl/olor-$_tag-$target.tar.gz" -C "$work/build" "olor-$_tag-$target"
}

write_sums() {
	{
		for _name in "olor-v0.2.0-$target.tar.gz" "olor-v0.1.0-$target.tar.gz"; do
			if [ -f "$dl/$_name" ]; then
				printf '%s  %s\n' "$(hash_of "$dl/$_name")" "$_name"
			fi
		done
	} >"$dl/SHA256SUMS.txt"
}

make_pkg v0.2.0 'olor 0.2.0'
make_pkg v0.1.0 'olor 0.1.0'
write_sums
cp "$dl/olor-v0.2.0-$target.tar.gz" "$work/good.tar.gz"
cp "$dl/SHA256SUMS.txt" "$work/good-sums.txt"

# ---------------------------------------------------------------------------
# Local HTTP server (HEAD and GET, 302 on releases/latest).
# ---------------------------------------------------------------------------

cat >"$work/server.py" <<'PY'
import functools
import http.server
import sys

root = sys.argv[1]
port_file = sys.argv[2]
log_file = sys.argv[3]
prefix = '/1cadumagalhaes/olorin'


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=root, **kwargs)

    def record(self):
        try:
            with open(log_file, 'a') as fh:
                fh.write('%s %s\n' % (self.command, self.path))
        except OSError:
            pass

    def send_head(self):
        self.record()
        path = self.path.split('?', 1)[0].rstrip('/')
        if path == prefix + '/releases/latest':
            self.send_response(302)
            self.send_header('Location', prefix + '/releases/tag/v0.2.0')
            self.send_header('Content-Length', '0')
            self.end_headers()
            return None
        return super().send_head()

    def log_request(self, code='-', size='-'):
        pass

    def log_message(self, fmt, *args):
        pass


class Server(http.server.HTTPServer):
    allow_reuse_address = True


server = Server(('127.0.0.1', 0), functools.partial(Handler))
with open(port_file, 'w') as fh:
    fh.write(str(server.server_address[1]))
server.serve_forever()
PY

rm -f "$work/port"
python3 "$work/server.py" "$www" "$work/port" "$work/requests.log" >"$work/server.log" 2>&1 &
server_pid=$!

tries=0
while [ ! -s "$work/port" ]; do
	tries=$((tries + 1))
	if [ "$tries" -gt 50 ]; then
		cat "$work/server.log" >&2 || true
		fail "fixture HTTP server did not start"
	fi
	sleep 1
done
base=http://127.0.0.1:$(cat "$work/port")

# ---------------------------------------------------------------------------
# Helpers for running the installer.
# ---------------------------------------------------------------------------

requests_total() {
	if [ -f "$work/requests.log" ]; then
		wc -l <"$work/requests.log" | tr -d ' '
	else
		printf '0'
	fi
}

requests_since() {
	tail -n "+$(( $1 + 1 ))" "$work/requests.log"
}

run_case() {
	# run_case <logfile> <install_dir> <extra env assignments> [installer args...]
	_log=$1
	_idir=$2
	_envs=$3
	shift 3
	set +e
	# The unquoted $_envs is intentional: it is a list of KEY=VALUE words.
	env HOME="$home" OLOR_INSTALL_DIR="$_idir" OLOR_GITHUB_URL="$base" $_envs \
		sh "$installer" "$@" >"$_log" 2>&1
	_rc=$?
	set -e
	return "$_rc"
}

assert_installed() {
	# assert_installed <dir> <label> <expected version line>
	_dir=$1
	_label=$2
	_expected=$3
	if [ ! -f "$_dir/olor" ]; then
		fail "$_label: no binary at $_dir/olor"
	fi
	if [ ! -x "$_dir/olor" ]; then
		fail "$_label: $_dir/olor is not executable"
	fi
	_mode=$(mode_of "$_dir/olor")
	if [ "$_mode" != "755" ]; then
		fail "$_label: expected mode 755, got $_mode"
	fi
	_out=$("$_dir/olor" --version)
	if [ "$_out" != "$_expected" ]; then
		fail "$_label: expected version '$_expected', got '$_out'"
	fi
}

assert_no_temp_bin() {
	# assert_no_temp_bin <dir> <label>
	_dir=$1
	_label=$2
	_count=0
	for _f in "$_dir"/.olor.tmp.*; do
		if [ -e "$_f" ]; then
			_count=$((_count + 1))
		fi
	done
	if [ "$_count" != "0" ]; then
		fail "$_label: $_count leftover .olor.tmp.* file(s) in $_dir"
	fi
}

# ---------------------------------------------------------------------------
# Scenario 1: static checks.
# ---------------------------------------------------------------------------

if ! sh -n "$installer" 2>"$work/sh-n1.txt"; then
	fail "install.sh failed sh -n: $(cat "$work/sh-n1.txt")"
fi
if ! sh -n "$self" 2>"$work/sh-n2.txt"; then
	fail "test-install.sh failed sh -n: $(cat "$work/sh-n2.txt")"
fi
if [ ! -f "$ps1" ]; then
	fail "install.ps1 is missing"
fi
check_bytes "$installer"
check_bytes "$ps1"
check_bytes "$self"
check_no_bashisms "$installer"
check_no_bashisms "$self"
pass "scenario 1: static checks (sh -n, pure ASCII, LF only, no bashisms)"

# ---------------------------------------------------------------------------
# Scenario 2: --help exits 0 without touching the install dir or the network.
# ---------------------------------------------------------------------------

help_dir=$work/help-dir
before=$(requests_total)
rc=0
set +e
HOME="$home" OLOR_INSTALL_DIR="$help_dir" OLOR_GITHUB_URL="$base" sh "$installer" --help >"$work/help.out" 2>&1
rc=$?
set -e
[ "$rc" -eq 0 ] || fail "--help exited $rc"
[ -s "$work/help.out" ] || fail "--help printed nothing"
grep -q 'Usage' "$work/help.out" || fail "--help has no Usage line"
[ ! -e "$help_dir" ] || fail "--help created $help_dir"
[ "$(requests_total)" -eq "$before" ] || fail "--help made an HTTP request"
pass "scenario 2: --help exits 0, prints usage, touches no files and no network"

# ---------------------------------------------------------------------------
# Scenario 3: latest -> redirect -> checksum -> install -> migrate.
# ---------------------------------------------------------------------------

dir3=$work/bin3
marker3=$work/migrate3
before=$(requests_total)
rc=0
run_case "$work/log3" "$dir3" "TEST_MIGRATE_MARKER=$marker3" || rc=$?
[ "$rc" -eq 0 ] || fail "latest install failed (exit $rc): $(tail -n 5 "$work/log3")"
assert_installed "$dir3" "latest install" "olor 0.2.0"
[ -f "$marker3" ] || fail "latest install did not run 'olor migrate'"
grep -q "Installed olor to $dir3/olor" "$work/log3" || fail "installer did not report the install path"
window=$(requests_since "$before")
printf '%s\n' "$window" | grep -q '/releases/latest' || fail "installer never followed releases/latest"
printf '%s\n' "$window" | grep -q "/releases/download/v0.2.0/olor-v0.2.0-$target.tar.gz" || fail "installer did not download the release archive"
printf '%s\n' "$window" | grep -q '/releases/download/v0.2.0/SHA256SUMS.txt' || fail "installer did not download SHA256SUMS.txt"
pass "scenario 3: latest resolves through the redirect, SHA-256 matches, binary installed and migrated"

# ---------------------------------------------------------------------------
# Scenario 4: explicit "0.2.0" normalizes to v0.2.0 and --no-migrate skips it.
# ---------------------------------------------------------------------------

dir4=$work/bin4
marker4=$work/migrate4
before=$(requests_total)
rc=0
run_case "$work/log4" "$dir4" "TEST_MIGRATE_MARKER=$marker4" --version 0.2.0 --no-migrate || rc=$?
[ "$rc" -eq 0 ] || fail "versioned --no-migrate install failed (exit $rc): $(tail -n 5 "$work/log4")"
assert_installed "$dir4" "versioned install" "olor 0.2.0"
[ ! -e "$marker4" ] || fail "--no-migrate still ran 'olor migrate'"
window=$(requests_since "$before")
printf '%s\n' "$window" | grep -q '/releases/download/v0.2.0/olor-v0.2.0-' || fail "0.2.0 was not normalized to v0.2.0"
if printf '%s\n' "$window" | grep -q '/releases/latest'; then
	fail "an explicit version still resolved releases/latest"
fi
pass "scenario 4: explicit 0.2.0 normalizes to v0.2.0 and --no-migrate skips migration"

# ---------------------------------------------------------------------------
# Scenario 5: a tampered archive fails SHA-256 and never replaces the binary.
# ---------------------------------------------------------------------------

printf 'tampered\n' >>"$dl/olor-v0.2.0-$target.tar.gz"
dir5=$work/bin5
mkdir -p "$dir5"
printf '#!/bin/sh\nprintf "olor 0.1.0\\n"\n' >"$dir5/olor"
chmod 0755 "$dir5/olor"
rc=0
run_case "$work/log5" "$dir5" "" --version v0.2.0 || rc=$?
if [ "$rc" -eq 0 ]; then
	fail "tampered archive was installed anyway"
fi
grep -q 'SHA-256 mismatch' "$work/log5" || fail "tampered archive did not report a SHA-256 mismatch: $(tail -n 3 "$work/log5")"
[ "$("$dir5/olor" --version)" = "olor 0.1.0" ] || fail "tampered archive overwrote the existing binary"
assert_no_temp_bin "$dir5" "tampered archive"
cp "$work/good.tar.gz" "$dl/olor-v0.2.0-$target.tar.gz"
pass "scenario 5: tampered tarball fails SHA-256 and leaves the existing binary untouched"

# ---------------------------------------------------------------------------
# Scenario 6: an archive missing from SHA256SUMS.txt installs nothing.
# ---------------------------------------------------------------------------

grep -v "olor-v0.2.0-$target.tar.gz" "$work/good-sums.txt" >"$dl/SHA256SUMS.txt"
dir6=$work/bin6
rc=0
run_case "$work/log6" "$dir6" "" --version v0.2.0 || rc=$?
if [ "$rc" -eq 0 ]; then
	fail "installer accepted a release with no checksum entry"
fi
grep -q 'no entry' "$work/log6" || fail "missing checksum entry was not reported: $(tail -n 3 "$work/log6")"
[ ! -e "$dir6/olor" ] || fail "installer installed a binary without a checksum entry"
cp "$work/good-sums.txt" "$dl/SHA256SUMS.txt"
pass "scenario 6: missing SHA256SUMS.txt entry fails and installs nothing"

# ---------------------------------------------------------------------------
# Scenario 7: invalid versions fail before any download.
# ---------------------------------------------------------------------------

for bad in '../evil' 'v1.0;id'; do
	dir7=$work/bin7
	before=$(requests_total)
	rc=0
	run_case "$work/log7" "$dir7" "" --version "$bad" || rc=$?
	if [ "$rc" -eq 0 ]; then
		fail "installer accepted the invalid version '$bad'"
	fi
	grep -q 'invalid version' "$work/log7" || fail "invalid version '$bad' was not reported: $(tail -n 3 "$work/log7")"
	[ ! -e "$dir7/olor" ] || fail "invalid version '$bad' installed a binary"
	[ "$(requests_total)" -eq "$before" ] || fail "invalid version '$bad' still made an HTTP request"
done
pass "scenario 7: invalid versions (../evil, v1.0;id) fail before any download"

# ---------------------------------------------------------------------------
# Scenario 8: an unsupported OLOR_TARGET fails cleanly.
# ---------------------------------------------------------------------------

dir8=$work/bin8
before=$(requests_total)
rc=0
run_case "$work/log8" "$dir8" "OLOR_TARGET=sparc64-unknown-linux-gnu" || rc=$?
if [ "$rc" -eq 0 ]; then
	fail "installer accepted an unsupported OLOR_TARGET"
fi
grep -q 'unsupported OLOR_TARGET' "$work/log8" || fail "unsupported target was not reported: $(tail -n 3 "$work/log8")"
[ ! -e "$dir8/olor" ] || fail "unsupported target installed a binary"
[ "$(requests_total)" -eq "$before" ] || fail "unsupported target still made an HTTP request"
pass "scenario 8: unsupported OLOR_TARGET fails cleanly with no download"

# ---------------------------------------------------------------------------
# Scenario 9: a failing `olor migrate` fails the installer.
# ---------------------------------------------------------------------------

dir9=$work/bin9
rc=0
run_case "$work/log9" "$dir9" "TEST_MIGRATE_FAIL=1" || rc=$?
if [ "$rc" -eq 0 ]; then
	fail "installer exited 0 although 'olor migrate' failed"
fi
grep -q 'migrate' "$work/log9" || fail "migrate failure was not reported: $(tail -n 3 "$work/log9")"
pass "scenario 9: a failing 'olor migrate' fails the installer with a non-zero exit"

# ---------------------------------------------------------------------------
# Scenario 10: atomic upgrade over an older binary, no temp files left behind.
# ---------------------------------------------------------------------------

dir10=$work/bin10
mkdir -p "$dir10"
printf '#!/bin/sh\nprintf "olor 0.1.0\\n"\n' >"$dir10/olor"
chmod 0755 "$dir10/olor"
rc=0
run_case "$work/log10" "$dir10" "" --no-migrate || rc=$?
[ "$rc" -eq 0 ] || fail "upgrade over an existing binary failed (exit $rc): $(tail -n 5 "$work/log10")"
assert_installed "$dir10" "upgrade" "olor 0.2.0"
assert_no_temp_bin "$dir10" "upgrade"
pass "scenario 10: upgrade replaces an older binary atomically and leaves no .olor.tmp.* behind"

# ---------------------------------------------------------------------------
# Scenario 11 (when wget exists): the wget downloader path, with no curl in PATH.
# ---------------------------------------------------------------------------

if ! command -v wget >/dev/null 2>&1; then
	skip "scenario 11: wget downloader path (wget not installed)"
else
	shim=$work/shim
	mkdir -p "$shim"
	shim_ok=1
	shim_tools="uname grep sed awk tail tr cut tar gzip chmod cp mv mkdir mktemp rm wget"
	case $hash_tool in
	sha256sum) shim_tools="$shim_tools sha256sum" ;;
	shasum) shim_tools="$shim_tools shasum" ;;
	openssl) shim_tools="$shim_tools openssl" ;;
	esac
	missing=
	for tool in $shim_tools; do
		src=$(command -v "$tool" 2>/dev/null || true)
		if [ -z "$src" ]; then
			shim_ok=0
			missing="$missing $tool"
			continue
		fi
		ln -sf "$src" "$shim/$tool" || shim_ok=0
	done
	if [ "$shim_ok" != "1" ]; then
		skip "scenario 11: wget downloader path (missing tool:$missing)"
	else
		dir11=$work/bin11
		marker11=$work/migrate11
		rc=0
		set +e
		env PATH="$shim" HOME="$home" OLOR_INSTALL_DIR="$dir11" OLOR_GITHUB_URL="$base" \
			TEST_MIGRATE_MARKER="$marker11" /bin/sh "$installer" >"$work/log11" 2>&1
		rc=$?
		set -e
		[ "$rc" -eq 0 ] || fail "wget install failed (exit $rc): $(tail -n 5 "$work/log11")"
		assert_installed "$dir11" "wget install" "olor 0.2.0"
		[ -f "$marker11" ] || fail "wget install did not run 'olor migrate'"
		[ ! -e "$shim/curl" ] || fail "the wget scenario leaked a curl into PATH"
		pass "scenario 11: wget downloader path works with no curl in PATH"
	fi
fi

total=$((passes + skips))
printf '%d/%d scenarios passed' "$passes" "$total"
if [ "$skips" -gt 0 ]; then
	printf ' (%d skipped)' "$skips"
fi
printf '\n'
