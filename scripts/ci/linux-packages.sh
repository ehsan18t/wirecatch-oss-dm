#!/usr/bin/env bash
# Installs the Ubuntu packages a list names, for CI (D55).
#
# Usage: bash scripts/ci/linux-packages.sh LIST CACHE_DIR
#
# LIST names one package per line (`#` starts a comment). On a cache hit for this runner image and list, apt installs the local .deb files in dependency order without contacting a mirror. An incomplete cache falls back to the bounded downloads below.
#
# A mirror sometimes slows to a crawl for one runner, once for 49 minutes, so no download may take long: every mirror gets a probe of PROBE_SECONDS, and the mirrors are tried fastest first, each with STEP_SECONDS for its package lists and again for the packages. A mirror that runs out of time, or leaves a file with no data for HANG_SECONDS, gives way to the next; what it already downloaded is kept. apt reads only the source list written here, so no other repository on the runner can hold it up either. Every mirror serves the same files signed by Ubuntu's archive key, which apt checks.
set -euo pipefail

arch=$(dpkg --print-architecture)
if [ "$arch" = amd64 ]; then
  MIRRORS=(
    http://azure.archive.ubuntu.com/ubuntu
    http://archive.ubuntu.com/ubuntu
    http://us.archive.ubuntu.com/ubuntu
    http://mirrors.edge.kernel.org/ubuntu
  )
else
  # Every other architecture is served from Ubuntu's ports archive.
  MIRRORS=(
    http://azure.ports.ubuntu.com/ubuntu-ports
    http://ports.ubuntu.com/ubuntu-ports
  )
fi
# The first PROBE_BYTES of a large file every mirror has; a mirror that cannot send them within PROBE_SECONDS is slow.
PROBE_BYTES=$((10 * 1024 * 1024))
PROBE_SECONDS=10
STEP_SECONDS=120
HANG_SECONDS=15

list=$1
sudo=()
[ "$(id -u)" = 0 ] || sudo=(sudo)

mapfile -t packages < <(sed -e 's/#.*//' -e 's/[[:space:]]//g' "$list" | grep -v '^$')
mkdir -p "$2"
# apt interprets relative file names without ./ as package names.
cache=$(cd "$2" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
: >"$work/empty.list"
mkdir -p "$work/sources"
apt=(apt-get -q -y
  -o "Dir::Etc::SourceList=$work/empty.list" -o "Dir::Etc::SourceParts=$work/sources"
  -o "Acquire::http::Timeout=$HANG_SECONDS" -o "Acquire::Retries=1"
  -o "APT::Keep-Downloaded-Packages=true")

cached_debs=("$cache"/*.deb)
if [[ -f ${cached_debs[0]} ]]; then
  # No mirror is configured yet. Resolve the entire request before touching dpkg's state:
  # a cached package may need a newer library configured before it can even be unpacked.
  cached_install=(install --no-remove --no-install-recommends "${packages[@]}" "${cached_debs[@]}")
  if "${sudo[@]}" "${apt[@]}" --simulate "${cached_install[@]}"; then
    echo "Installing ${#packages[@]} packages from the cache."
    "${sudo[@]}" "${apt[@]}" "${cached_install[@]}"
    exit 0
  fi
  echo "::warning::The cache cannot satisfy the package list; downloading it instead."
  rm -f -- "${cached_debs[@]}"
fi

codename=$(. /etc/os-release && echo "$VERSION_CODENAME")
echo "Probing ${#MIRRORS[@]} mirrors for ${PROBE_SECONDS} seconds."
for i in "${!MIRRORS[@]}"; do
  curl --silent --output /dev/null --range "0-$((PROBE_BYTES - 1))" --max-time "$PROBE_SECONDS" \
    --write-out '%{speed_download}' "${MIRRORS[$i]}/dists/$codename/Contents-$arch.gz" >"$work/probe-$i" 2>/dev/null &
done
wait
ranked=()
while read -r speed mirror; do
  awk -v s="$speed" -v m="$mirror" 'BEGIN { printf "  %6.1f MB/s  %s\n", s / 1048576, m }'
  ranked+=("$mirror")
done < <(for i in "${!MIRRORS[@]}"; do
  speed=$(cat "$work/probe-$i")
  echo "${speed:-0} ${MIRRORS[$i]}"
done | sort -rn -k1,1)

# So the cache gets this install's packages and nothing else.
"${sudo[@]}" rm -f /var/cache/apt/archives/*.deb

for mirror in "${ranked[@]}"; do
  echo "Downloading from $mirror."
  cat >"$work/sources/ubuntu.sources" <<EOF
Types: deb
URIs: $mirror/
Suites: $codename $codename-updates $codename-security
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
  if timeout --kill-after=10 "$STEP_SECONDS" "${sudo[@]}" "${apt[@]}" update &&
    timeout --kill-after=10 "$STEP_SECONDS" "${sudo[@]}" "${apt[@]}" install --download-only --fix-broken --no-install-recommends "${packages[@]}"; then
    cp /var/cache/apt/archives/*.deb "$cache"/ 2>/dev/null || true
    "${sudo[@]}" "${apt[@]}" install --no-download --fix-broken --no-install-recommends "${packages[@]}"
    exit 0
  fi
  echo "::warning::$mirror did not finish within ${STEP_SECONDS} seconds; trying the next mirror."
done

echo "::error::No mirror delivered the packages."
exit 1
