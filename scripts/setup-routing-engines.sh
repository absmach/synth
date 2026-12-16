#!/usr/bin/env bash
#
# Install the external routing engines Synth drives.
#
# Synth does not generate copper itself: `synth export-kicad` / `synth route`
# hand the un-routed board to KiCadRoutingTools (the default), FreeRouting,
# FastRoute, Oxitrace, Trouting or pcb-router and then validate what comes
# back. No engine is vendored, so a fresh checkout has to fetch them. This
# script does that, idempotently, without root: it sets up
# KiCadRoutingTools and Trouting checkouts with Pythons that can import
# KiCad's `pcbnew`, downloads the pinned FreeRouting JAR, installs the
# pinned FastRoute binary for this platform, builds the pinned Oxitrace
# commit (it publishes no releases yet) into its conventional install
# location, and installs the pinned pcb-router wheel into a venv.
#
# It prints the environment Synth needs at the end; nothing is written to your
# shell profile.
#
# Usage:
#   scripts/setup-routing-engines.sh [--freerouting-only|--krt-only]
#                                    [--fastroute-only|--oxitrace-only]
#                                    [--trouting-only|--pcb-router-only] [--check]
#                                    [--krt-dir DIR] [--krt-python PYTHON]
#
set -euo pipefail

# The JAR the adapter searches for by name; bump both together.
FREEROUTING_VERSION="2.6.0"
FREEROUTING_URL="https://github.com/freerouting/freerouting/releases/download/v${FREEROUTING_VERSION}/freerouting-${FREEROUTING_VERSION}.jar"
KRT_REPO="https://github.com/drandyhaas/KiCadRoutingTools.git"
# Pinned, like the FreeRouting JAR. An unpinned clone of the default branch
# gave two people on different days two different routers, which is the one
# thing a reproducible export cannot tolerate. Bump deliberately, and re-check
# KRT_REQUIRED_CAPABILITIES in crates/synth-router/src/capability.rs when you
# do -- the tokens are asserted against the checkout before every route.
KRT_VERSION="v0.24.5"
KRT_DEFAULT_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/kicad-routing-tools"
# FastRoute publishes per-platform tarballs and a SHA256SUMS.txt beside them;
# the checksum is verified before anything is extracted.
FASTROUTE_VERSION="0.1.16"
FASTROUTE_BASE_URL="https://github.com/parisxmas/fastroute/releases/download/v${FASTROUTE_VERSION}"
# `resolve_fastroute` in crates/synth-router/src/capability.rs searches exactly
# this path before falling back to PATH; keep the two in step.
FASTROUTE_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/fastroute"
FASTROUTE_BIN="${FASTROUTE_DIR}/fastroute"
# Oxitrace publishes no GitHub releases or tags yet, so it is pinned by
# commit and built from source. Bump deliberately: the binary in
# OXITRACE_BIN must be rebuilt from the new commit, which the version probe
# below cannot tell apart — the checkout's HEAD is the provenance.
OXITRACE_REPO="https://github.com/pleahmacaka/oxitrace.git"
OXITRACE_COMMIT="852b64cc985868f7eb40d274b50376ed88a11c1e"
# `resolve_oxitrace` in crates/synth-router/src/capability.rs searches exactly
# this path before falling back to PATH; keep the two in step.
OXITRACE_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/oxitrace"
OXITRACE_BIN="${OXITRACE_DIR}/oxt"
OXITRACE_SRC_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/oxitrace-src"
# Trouting is a tagged Python checkout with no prebuilt binary; like KRT it
# is cloned at the pinned tag and its requirements installed into a venv
# layered over a pcbnew-capable interpreter.
TROUTING_REPO="https://github.com/TommyHolt/trouting.git"
TROUTING_VERSION="v0.4.9"
TROUTING_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/trouting"
# pcb-router is a pre-release (v0.1.0a1); install its pinned wheel into a
# venv layered over a pcbnew-capable interpreter, like the Trouting/KRT
# Pythons. `resolve_pcb_router` in capability.rs searches exactly
# PCB_ROUTER_BIN below; keep the two in step.
PCB_ROUTER_VERSION="v0.1.0a1"
PCB_ROUTER_WHEEL="https://github.com/embeddedci-com/pcb-router/releases/download/${PCB_ROUTER_VERSION}/pcb_router-0.1.0a1-py3-none-any.whl"
PCB_ROUTER_VENV_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/pcb-router-venv"
PCB_ROUTER_BIN="${PCB_ROUTER_VENV_DIR}/bin/pcb-router"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
JAR_DIR="${REPO_ROOT}/tools/freerouting"
JAR_PATH="${JAR_DIR}/freerouting-${FREEROUTING_VERSION}.jar"
# `resolve_jar` in crates/synth-router/src/freerouting.rs also searches
# $XDG_DATA_HOME/synth/freerouting (tool_roots' last entry), so a copy
# there makes FreeRouting work from any worktree or a copied binary with
# no environment configured. Keep the two in step.
FREEROUTING_DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth/freerouting"
FREEROUTING_DATA_JAR="${FREEROUTING_DATA_DIR}/freerouting-${FREEROUTING_VERSION}.jar"

DO_FREEROUTING=1
DO_KRT=1
DO_FASTROUTE=1
DO_OXITRACE=1
DO_TROUTING=1
DO_PCB_ROUTER=1
CHECK_ONLY=0
KRT_DIR="${KRT_DEFAULT_DIR}"
KRT_PYTHON=""

say() { printf '%s\n' "$*"; }
info() { printf '  %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --freerouting-only) DO_KRT=0; DO_FASTROUTE=0; DO_OXITRACE=0; DO_TROUTING=0; DO_PCB_ROUTER=0 ;;
    --krt-only) DO_FREEROUTING=0; DO_FASTROUTE=0; DO_OXITRACE=0; DO_TROUTING=0; DO_PCB_ROUTER=0 ;;
    --fastroute-only) DO_FREEROUTING=0; DO_KRT=0; DO_OXITRACE=0; DO_TROUTING=0; DO_PCB_ROUTER=0 ;;
    --oxitrace-only) DO_FREEROUTING=0; DO_KRT=0; DO_FASTROUTE=0; DO_TROUTING=0; DO_PCB_ROUTER=0 ;;
    --trouting-only) DO_FREEROUTING=0; DO_KRT=0; DO_FASTROUTE=0; DO_OXITRACE=0; DO_PCB_ROUTER=0 ;;
    --pcb-router-only) DO_FREEROUTING=0; DO_KRT=0; DO_FASTROUTE=0; DO_OXITRACE=0; DO_TROUTING=0 ;;
    --check) CHECK_ONLY=1 ;;
    --krt-dir) KRT_DIR="${2:?--krt-dir needs a path}"; shift ;;
    --krt-python) KRT_PYTHON="${2:?--krt-python needs a path}"; shift ;;
    -h|--help) sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
  shift
done

# ── FreeRouting ──────────────────────────────────────────────────────────────

is_zip() {
  # A JAR is a zip; check the magic rather than trusting the extension, so a
  # truncated download or an HTML error page is caught here and not at run time.
  [ -f "$1" ] && [ "$(head -c 2 "$1" 2>/dev/null)" = "PK" ]
}

# Mirror the checkout JAR into the conventional data directory (and the
# reverse), so Synth finds it with no SYNTH_FREEROUTING_JAR set, from any
# worktree. Best-effort: a read-only home must not fail the install.
ensure_conventional_jar() {
  local src="$1" dst="$2"
  [ -f "${src}" ] || return 0
  if [ "${src}" != "${dst}" ] && ! cmp -s "${src}" "${dst}" 2>/dev/null; then
    mkdir -p "$(dirname "${dst}")" 2>/dev/null || return 0
    if cp "${src}" "${dst}" 2>/dev/null; then
      info "mirrored to the conventional location: ${dst}"
    else
      warn "could not mirror the JAR to ${dst} (Synth will still find ${src})"
    fi
  fi
}

install_freerouting() {
  say "FreeRouting ${FREEROUTING_VERSION}"
  if is_zip "${JAR_PATH}"; then
    info "already installed: ${JAR_PATH}"
    ensure_conventional_jar "${JAR_PATH}" "${FREEROUTING_DATA_JAR}"
    return 0
  fi
  if is_zip "${FREEROUTING_DATA_JAR}"; then
    info "already installed: ${FREEROUTING_DATA_JAR}"
    ensure_conventional_jar "${FREEROUTING_DATA_JAR}" "${JAR_PATH}"
    return 0
  fi
  if [ "${CHECK_ONLY}" = 1 ]; then
    warn "not installed: looked for ${JAR_PATH} and ${FREEROUTING_DATA_JAR}"
    return 0
  fi
  mkdir -p "${JAR_DIR}"
  local tmp="${JAR_PATH}.partial"
  info "downloading ${FREEROUTING_URL}"
  if command -v curl >/dev/null 2>&1; then
    curl -fL --retry 3 -o "${tmp}" "${FREEROUTING_URL}" || die "download failed"
  elif command -v wget >/dev/null 2>&1; then
    wget -O "${tmp}" "${FREEROUTING_URL}" || die "download failed"
  else
    die "need curl or wget to download the FreeRouting JAR"
  fi
  is_zip "${tmp}" || die "downloaded file is not a JAR (bad URL or truncated download?)"
  mv "${tmp}" "${JAR_PATH}"
  info "installed ${JAR_PATH}"
  ensure_conventional_jar "${JAR_PATH}" "${FREEROUTING_DATA_JAR}"
  if ! command -v java >/dev/null 2>&1; then
    warn "no java on PATH; FreeRouting needs a Java runtime (25+)"
  fi
}

# ── KiCadRoutingTools ────────────────────────────────────────────────────────

# A Python that can import KiCad's board bindings. `pcbnew` ships with KiCad's
# own Python and is usually absent from the python3 first on PATH, which is the
# single most common setup failure.
find_pcbnew_python() {
  local candidate
  for candidate in ${KRT_PYTHON:+$KRT_PYTHON} \
                   "${SYNTH_FREEROUTING_PYTHON:-}" \
                   "${SYNTH_TROUTING_PYTHON:-}" \
                   "${SYNTH_PCB_ROUTER_PYTHON:-}" \
                   python3 python3.14 python3.13 python3.12 python \
                   /usr/bin/python3.14 /usr/bin/python3; do
    [ -n "${candidate}" ] || continue
    if "${candidate}" -c 'import pcbnew' >/dev/null 2>&1; then
      printf '%s\n' "$(command -v "${candidate}" 2>/dev/null || printf '%s' "${candidate}")"
      return 0
    fi
  done
  return 1
}

has_krt_deps() {
  "$1" -c 'import numpy, scipy, shapely, PIL' >/dev/null 2>&1
}

install_krt() {
  say "KiCadRoutingTools ${KRT_VERSION}"
  if [ ! -d "${KRT_DIR}/.git" ]; then
    if [ "${CHECK_ONLY}" = 1 ]; then
      warn "no checkout at ${KRT_DIR}"
      return 0
    fi
    info "cloning ${KRT_VERSION} into ${KRT_DIR}"
    mkdir -p "$(dirname "${KRT_DIR}")"
    git clone --depth 1 --branch "${KRT_VERSION}" "${KRT_REPO}" "${KRT_DIR}" \
      || die "clone of ${KRT_VERSION} failed"
  else
    info "checkout: ${KRT_DIR}"
    local at
    at="$(git -C "${KRT_DIR}" describe --tags --exact-match 2>/dev/null || true)"
    if [ "${at}" = "${KRT_VERSION}" ]; then
      info "at ${KRT_VERSION}"
    elif [ "${CHECK_ONLY}" = 1 ]; then
      warn "checkout is at '${at:-an untagged commit}', not the pinned ${KRT_VERSION}"
    else
      # An existing checkout may be someone's work in progress, so a dirty
      # tree is reported and left alone rather than reset out from under them.
      if [ -n "$(git -C "${KRT_DIR}" status --porcelain 2>/dev/null)" ]; then
        warn "checkout has local changes; leaving it at '${at:-an untagged commit}' (wanted ${KRT_VERSION})"
      else
        info "moving ${at:-untagged} -> ${KRT_VERSION}"
        git -C "${KRT_DIR}" fetch --depth 1 origin "refs/tags/${KRT_VERSION}:refs/tags/${KRT_VERSION}" \
          >/dev/null 2>&1 || warn "could not fetch ${KRT_VERSION}"
        if git -C "${KRT_DIR}" checkout --quiet "${KRT_VERSION}" 2>/dev/null; then
          info "now at ${KRT_VERSION}"
          # The compiled router belongs to the old revision.
          rm -f "${KRT_DIR}/rust_router/grid_router.so"
        else
          warn "could not check out ${KRT_VERSION}; leaving the checkout as it is"
        fi
      fi
    fi
  fi

  local python
  if ! python="$(find_pcbnew_python)"; then
    warn "no Python on PATH can import 'pcbnew'; install KiCad's Python or pass --krt-python"
    return 1
  fi
  info "python:   ${python} (imports pcbnew)"

  if ! has_krt_deps "${python}"; then
    if [ "${CHECK_ONLY}" = 1 ]; then
      warn "KRT python dependencies missing in ${python}"
    else
      # A virtualenv layered over the interpreter's site-packages keeps
      # `pcbnew` visible while installing numpy/scipy/shapely/Pillow somewhere
      # writable — no --break-system-packages and no root.
      local venv="${KRT_DIR}/.venv"
      info "creating venv ${venv} (--system-site-packages)"
      "${python}" -m venv --system-site-packages "${venv}" || die "venv creation failed"
      "${venv}/bin/pip" install --quiet --upgrade pip || true
      info "installing KRT requirements"
      "${venv}/bin/pip" install --quiet -r "${KRT_DIR}/requirements.txt" \
        || die "pip install failed"
      python="${venv}/bin/python"
    fi
  fi

  if [ "${CHECK_ONLY}" = 0 ]; then
    if [ -f "${KRT_DIR}/rust_router/grid_router.so" ]; then
      info "grid_router already built"
    else
      info "building the Rust router"
      "${python}" "${KRT_DIR}/build_router.py" || die "build_router.py failed"
    fi
  fi
}

# ── FastRoute ────────────────────────────────────────────────────────────────

fetch_to() {
  # $1 destination, $2 URL
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 -o "$1" "$2"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$1" "$2"
  else
    die "need curl or wget to download ${2}"
  fi
}

# The release asset slug for this host. FastRoute ships linux/macos on x64 and
# arm64; anything else has no prebuilt binary and is reported, not guessed at.
fastroute_platform() {
  local os arch
  case "$(uname -s)" in
    Linux) os="linux" ;;
    Darwin) os="macos" ;;
    *) return 1 ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) arch="x64" ;;
    arm64|aarch64) arch="arm64" ;;
    *) return 1 ;;
  esac
  printf '%s-%s\n' "${os}" "${arch}"
}

install_fastroute() {
  say "FastRoute ${FASTROUTE_VERSION}"

  # An existing binary is kept only if it is the pinned version, so a stale
  # install is replaced rather than silently routing with another revision.
  if [ -x "${FASTROUTE_BIN}" ] \
     && "${FASTROUTE_BIN}" --version 2>/dev/null | grep -qF "${FASTROUTE_VERSION}"; then
    info "already installed: ${FASTROUTE_BIN}"
    return 0
  fi

  local platform
  if ! platform="$(fastroute_platform)"; then
    warn "no prebuilt FastRoute for $(uname -s)/$(uname -m); build it from source and set SYNTH_FASTROUTE_BIN"
    return 1
  fi

  if [ "${CHECK_ONLY}" = 1 ]; then
    if [ -x "${FASTROUTE_BIN}" ]; then
      warn "installed but not the pinned ${FASTROUTE_VERSION}: ${FASTROUTE_BIN}"
    else
      warn "not installed: ${FASTROUTE_BIN}"
    fi
    return 0
  fi

  command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 \
    || die "need sha256sum or shasum to verify the FastRoute download"
  command -v tar >/dev/null 2>&1 || die "need tar to unpack FastRoute"

  local tarball="fastroute-${FASTROUTE_VERSION}-${platform}.tar.gz"
  local tmp
  tmp="$(mktemp -d)" || die "mktemp failed"
  # shellcheck disable=SC2064
  trap "rm -rf '${tmp}'" RETURN

  info "downloading ${FASTROUTE_BASE_URL}/${tarball}"
  fetch_to "${tmp}/${tarball}" "${FASTROUTE_BASE_URL}/${tarball}" \
    || die "download failed"
  fetch_to "${tmp}/SHA256SUMS.txt" "${FASTROUTE_BASE_URL}/SHA256SUMS.txt" \
    || die "could not fetch SHA256SUMS.txt"

  local want have
  want="$(grep -F "${tarball}" "${tmp}/SHA256SUMS.txt" | awk '{print $1}' | head -n1)"
  [ -n "${want}" ] || die "${tarball} is not listed in SHA256SUMS.txt"
  if command -v sha256sum >/dev/null 2>&1; then
    have="$(sha256sum "${tmp}/${tarball}" | awk '{print $1}')"
  else
    have="$(shasum -a 256 "${tmp}/${tarball}" | awk '{print $1}')"
  fi
  [ "${want}" = "${have}" ] \
    || die "checksum mismatch for ${tarball} (expected ${want}, got ${have})"
  info "sha256 verified: ${have}"

  tar -xzf "${tmp}/${tarball}" -C "${tmp}" 2>/dev/null \
    || die "could not unpack ${tarball}"
  local unpacked="${tmp}/fastroute-${FASTROUTE_VERSION}-${platform}"
  [ -f "${unpacked}/fastroute" ] \
    || die "${tarball} has no fastroute binary where expected"

  mkdir -p "${FASTROUTE_DIR}"
  install -m 0755 "${unpacked}/fastroute" "${FASTROUTE_BIN}" \
    || die "could not install ${FASTROUTE_BIN}"
  # FastRoute is GPLv3 and is invoked as a separate process, never linked or
  # vendored; its licence text travels with the binary we installed.
  local doc
  for doc in LICENSE NOTICE; do
    [ -f "${unpacked}/${doc}" ] && cp "${unpacked}/${doc}" "${FASTROUTE_DIR}/${doc}"
  done
  info "installed ${FASTROUTE_BIN}"

  # The adapter refuses a binary that cannot answer `--version`, so prove it
  # here rather than at the first route.
  local reported
  if reported="$("${FASTROUTE_BIN}" --version 2>/dev/null)"; then
    info "version:  ${reported}"
  else
    warn "${FASTROUTE_BIN} did not answer --version; Synth will treat it as unavailable"
  fi
}

# ── Oxitrace ─────────────────────────────────────────────────────────────────

install_oxitrace() {
  say "Oxitrace ${OXITRACE_COMMIT}"
  # The built binary is trusted only when the source checkout it was built
  # from still sits at the pinned commit; a moved checkout means a stale
  # binary, which is rebuilt rather than silently routed with.
  local at=""
  if [ -d "${OXITRACE_SRC_DIR}/.git" ]; then
    at="$(git -C "${OXITRACE_SRC_DIR}" rev-parse HEAD 2>/dev/null || true)"
  fi
  if [ "${at}" = "${OXITRACE_COMMIT}" ] && [ -x "${OXITRACE_BIN}" ] \
     && "${OXITRACE_BIN}" --version >/dev/null 2>&1; then
    info "already installed: ${OXITRACE_BIN}"
    return 0
  fi
  if [ "${CHECK_ONLY}" = 1 ]; then
    if [ -x "${OXITRACE_BIN}" ]; then
      warn "installed but not built from the pinned ${OXITRACE_COMMIT}: ${OXITRACE_BIN}"
    else
      warn "not installed: ${OXITRACE_BIN}"
    fi
    return 0
  fi
  command -v cargo >/dev/null 2>&1 || die "need cargo to build Oxitrace from source"
  if [ ! -d "${OXITRACE_SRC_DIR}/.git" ]; then
    info "cloning ${OXITRACE_REPO} into ${OXITRACE_SRC_DIR}"
    mkdir -p "$(dirname "${OXITRACE_SRC_DIR}")"
    git clone --depth 1 "${OXITRACE_REPO}" "${OXITRACE_SRC_DIR}" \
      || die "clone of Oxitrace failed"
  fi
  if [ "$(git -C "${OXITRACE_SRC_DIR}" rev-parse HEAD 2>/dev/null || true)" != "${OXITRACE_COMMIT}" ]; then
    info "checking out ${OXITRACE_COMMIT}"
    git -C "${OXITRACE_SRC_DIR}" fetch --depth 1 origin "${OXITRACE_COMMIT}" \
      >/dev/null 2>&1 || git -C "${OXITRACE_SRC_DIR}" fetch --depth 1 origin \
      || die "could not fetch ${OXITRACE_COMMIT}"
    git -C "${OXITRACE_SRC_DIR}" checkout --quiet "${OXITRACE_COMMIT}" \
      || die "checkout of ${OXITRACE_COMMIT} failed"
  fi
  info "building Oxitrace (cargo build --release -p oxitrace-cli); this takes a while"
  (cd "${OXITRACE_SRC_DIR}" && cargo build --release -p oxitrace-cli) \
    || die "Oxitrace build failed"
  [ -x "${OXITRACE_SRC_DIR}/target/release/oxt" ] \
    || die "build produced no oxt binary where expected"
  mkdir -p "${OXITRACE_DIR}"
  install -m 0755 "${OXITRACE_SRC_DIR}/target/release/oxt" "${OXITRACE_BIN}" \
    || die "could not install ${OXITRACE_BIN}"
  # Oxitrace is GPL-3.0 and is invoked as a separate process, never linked
  # or vendored; its licence text travels with the checkout it was built
  # from, which is kept beside the binary for provenance.
  info "installed ${OXITRACE_BIN}"
  local reported
  if reported="$("${OXITRACE_BIN}" --version 2>/dev/null)"; then
    info "version:  ${reported} (commit ${OXITRACE_COMMIT})"
  else
    warn "${OXITRACE_BIN} did not answer --version; Synth will treat it as unavailable"
  fi
}

# ── Trouting ─────────────────────────────────────────────────────────────────

install_trouting() {
  say "Trouting ${TROUTING_VERSION}"
  if [ ! -d "${TROUTING_DIR}/.git" ]; then
    if [ "${CHECK_ONLY}" = 1 ]; then
      warn "no checkout at ${TROUTING_DIR}"
      return 0
    fi
    info "cloning ${TROUTING_VERSION} into ${TROUTING_DIR}"
    mkdir -p "$(dirname "${TROUTING_DIR}")"
    git clone --depth 1 --branch "${TROUTING_VERSION}" "${TROUTING_REPO}" "${TROUTING_DIR}" \
      || die "clone of ${TROUTING_VERSION} failed"
  else
    info "checkout: ${TROUTING_DIR}"
    local at
    at="$(git -C "${TROUTING_DIR}" describe --tags --exact-match 2>/dev/null || true)"
    if [ "${at}" = "${TROUTING_VERSION}" ]; then
      info "at ${TROUTING_VERSION}"
    elif [ "${CHECK_ONLY}" = 1 ]; then
      warn "checkout is at '${at:-an untagged commit}', not the pinned ${TROUTING_VERSION}"
    elif [ -n "$(git -C "${TROUTING_DIR}" status --porcelain 2>/dev/null)" ]; then
      warn "checkout has local changes; leaving it at '${at:-an untagged commit}' (wanted ${TROUTING_VERSION})"
    else
      info "moving ${at:-untagged} -> ${TROUTING_VERSION}"
      git -C "${TROUTING_DIR}" fetch --depth 1 origin "refs/tags/${TROUTING_VERSION}:refs/tags/${TROUTING_VERSION}" \
        >/dev/null 2>&1 || warn "could not fetch ${TROUTING_VERSION}"
      git -C "${TROUTING_DIR}" checkout --quiet "${TROUTING_VERSION}" 2>/dev/null \
        || warn "could not check out ${TROUTING_VERSION}; leaving the checkout as it is"
    fi
  fi

  local python
  if ! python="$(find_pcbnew_python)"; then
    warn "no Python on PATH can import 'pcbnew'; install KiCad's Python or set SYNTH_TROUTING_PYTHON"
    return 1
  fi
  info "python:   ${python} (imports pcbnew)"

  # find_pcbnew_python found a venv python only via KRT_PYTHON-style env in
  # the KRT search; a Trouting venv this script made sits beside the
  # checkout, so prefer it when it still imports pcbnew.
  local venv_python="${TROUTING_DIR}/.venv/bin/python"
  if [ -x "${venv_python}" ] && "${venv_python}" -c 'import pcbnew' >/dev/null 2>&1; then
    python="${venv_python}"
  fi

  if ! has_krt_deps "${python}"; then
    if [ "${CHECK_ONLY}" = 1 ]; then
      warn "Trouting python dependencies missing in ${python}"
    else
      local venv="${TROUTING_DIR}/.venv"
      info "creating venv ${venv} (--system-site-packages)"
      "${python}" -m venv --system-site-packages "${venv}" || die "venv creation failed"
      "${venv}/bin/pip" install --quiet --upgrade pip || true
      info "installing Trouting requirements"
      "${venv}/bin/pip" install --quiet -r "${TROUTING_DIR}/requirements.txt" \
        || die "pip install failed"
    fi
  fi
}

# ── pcb-router ───────────────────────────────────────────────────────────────

install_pcb_router() {
  say "pcb-router ${PCB_ROUTER_VERSION}"
  if [ -x "${PCB_ROUTER_BIN}" ] \
     && "${PCB_ROUTER_BIN}" --version 2>/dev/null | grep -q "pcb-router 0.1.0a1"; then
    info "already installed: ${PCB_ROUTER_BIN}"
    return 0
  fi
  if [ "${CHECK_ONLY}" = 1 ]; then
    if [ -x "${PCB_ROUTER_BIN}" ]; then
      warn "installed but not the pinned ${PCB_ROUTER_VERSION}: ${PCB_ROUTER_BIN}"
    else
      warn "not installed: ${PCB_ROUTER_BIN}"
    fi
    return 0
  fi
  local python
  if ! python="$(find_pcbnew_python)"; then
    warn "no Python on PATH can import 'pcbnew'; install KiCad's Python or set SYNTH_PCB_ROUTER_PYTHON"
    return 1
  fi
  info "python:   ${python} (imports pcbnew)"
  if [ ! -x "${PCB_ROUTER_VENV_DIR}/bin/python" ]; then
    info "creating venv ${PCB_ROUTER_VENV_DIR} (--system-site-packages)"
    "${python}" -m venv --system-site-packages "${PCB_ROUTER_VENV_DIR}" \
      || die "venv creation failed"
  fi
  info "installing pcb-router ${PCB_ROUTER_VERSION} wheel"
  "${PCB_ROUTER_VENV_DIR}/bin/pip" install --quiet --upgrade pip || true
  "${PCB_ROUTER_VENV_DIR}/bin/pip" install --quiet "${PCB_ROUTER_WHEEL}" \
    || die "pip install of pcb-router failed"
  # pcb-router is Apache-2.0 and invoked as a separate process over files,
  # never vendored; the venv is its install, kept outside this repository.
  [ -x "${PCB_ROUTER_BIN}" ] || die "install produced no ${PCB_ROUTER_BIN}"
  info "version:  $("${PCB_ROUTER_BIN}" --version 2>/dev/null)"
}

# ── Synth's own router helpers ───────────────────────────────────────────────
#
# `repo_tool` in synth-router searches SYNTH_TOOLS_DIR, the checkout's
# tools/ and finally $XDG_DATA_HOME/synth — in that order — for the KRT and
# FreeRouting adapter scripts. Mirroring them (and their sibling modules:
# freeroute_autoroute.py imports import_freerouting_ses_text and shells out
# to freeroute_postprocess.py beside itself) into the conventional
# directory is what
# lets a copied `synth` binary run routing outside any checkout: without
# it, KRT reports unavailable from a copied binary even with its checkout
# installed. A checkout's own tools/ still wins when present, so a stale
# mirror never shadows the tree the binary was built from.

SYNTH_HELPER_SCRIPTS="kicad_routing_tools_route.py freeroute_autoroute.py freeroute_postprocess.py import_freerouting_ses_text.py"
SYNTH_HELPER_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/synth"

install_synth_helpers() {
  say "Synth router helpers"
  local missing="" script
  for script in ${SYNTH_HELPER_SCRIPTS}; do
    if [ ! -f "${SYNTH_HELPER_DIR}/${script}" ]; then
      missing="${missing} ${script}"
    fi
  done
  if [ "${CHECK_ONLY}" = 1 ]; then
    if [ -n "${missing}" ]; then
      warn "helpers not mirrored to ${SYNTH_HELPER_DIR}:${missing}"
    else
      info "helpers mirrored in ${SYNTH_HELPER_DIR}"
    fi
    return 0
  fi
  mkdir -p "${SYNTH_HELPER_DIR}" || die "could not create ${SYNTH_HELPER_DIR}"
  local copied=0
  for script in ${SYNTH_HELPER_SCRIPTS}; do
    if ! cmp -s "${REPO_ROOT}/tools/${script}" "${SYNTH_HELPER_DIR}/${script}" 2>/dev/null; then
      cp "${REPO_ROOT}/tools/${script}" "${SYNTH_HELPER_DIR}/${script}" \
        || die "could not mirror ${script} to ${SYNTH_HELPER_DIR}"
      copied=$((copied + 1))
    fi
  done
  if [ "${copied}" = 0 ]; then
    info "helpers already mirrored in ${SYNTH_HELPER_DIR}"
  else
    info "mirrored ${copied} helper(s) to ${SYNTH_HELPER_DIR}"
  fi
}

# ── Report ───────────────────────────────────────────────────────────────────

report() {
  say ""
  say "Environment for Synth:"
  say "  export SYNTH_FREEROUTING_JAR=${JAR_PATH}"
  local python
  if python="$(find_pcbnew_python 2>/dev/null)"; then
    say "  export SYNTH_FREEROUTING_PYTHON=${python}"
  else
    say "  # SYNTH_FREEROUTING_PYTHON: no Python with pcbnew found yet"
  fi
  say "  export KICAD_ROUTING_TOOLS_REPO=${KRT_DIR}"
  if [ -x "${FASTROUTE_BIN}" ]; then
    say "  export SYNTH_FASTROUTE_BIN=${FASTROUTE_BIN}"
  else
    say "  # SYNTH_FASTROUTE_BIN: no FastRoute binary installed yet"
  fi
  if [ -x "${OXITRACE_BIN}" ]; then
    say "  export SYNTH_OXITRACE_BIN=${OXITRACE_BIN}"
  else
    say "  # SYNTH_OXITRACE_BIN: no Oxitrace binary installed yet"
  fi
  if [ -d "${TROUTING_DIR}" ]; then
    say "  export SYNTH_TROUTING_REPO=${TROUTING_DIR}"
  else
    say "  # SYNTH_TROUTING_REPO: no Trouting checkout installed yet"
  fi
  if [ -x "${PCB_ROUTER_BIN}" ]; then
    say "  export SYNTH_PCB_ROUTER_BIN=${PCB_ROUTER_BIN}"
  else
    say "  # SYNTH_PCB_ROUTER_BIN: no pcb-router binary installed yet"
  fi
  say ""
  say "Then check what Synth can see:"
  say "  synth routers"
}

if [ "${DO_FREEROUTING}" = 1 ]; then
  install_freerouting
else
  say "(skipping FreeRouting)"
fi
if [ "${DO_KRT}" = 1 ]; then
  install_krt || true
else
  say "(skipping KiCadRoutingTools)"
fi
if [ "${DO_FASTROUTE}" = 1 ]; then
  install_fastroute || true
else
  say "(skipping FastRoute)"
fi
if [ "${DO_OXITRACE}" = 1 ]; then
  install_oxitrace || true
else
  say "(skipping Oxitrace)"
fi
if [ "${DO_TROUTING}" = 1 ]; then
  install_trouting || true
else
  say "(skipping Trouting)"
fi
if [ "${DO_PCB_ROUTER}" = 1 ]; then
  install_pcb_router || true
else
  say "(skipping pcb-router)"
fi
install_synth_helpers || true
report
