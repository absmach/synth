#!/usr/bin/env bash
#
# Regression test for scripts/setup-routing-engines.sh interpreter discovery.
#
# install_trouting tells users to "set SYNTH_TROUTING_PYTHON" when no
# pcbnew-capable Python is found — but find_pcbnew_python never checked that
# variable, so the advice did not work for a KiCad Python outside the common
# names. This test extracts find_pcbnew_python from the setup script and
# proves a SYNTH_TROUTING_PYTHON interpreter is honoured (and that a bogus
# value falls through to the defaults instead of being trusted).
#
# Run: bash scripts/test_setup_routing_engines.sh

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SETUP="${SCRIPT_DIR}/setup-routing-engines.sh"

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT

# A stand-in interpreter: "imports pcbnew" (exit 0) and nothing else.
fake_python="${tmp}/fake-kicad-python"
printf '#!/bin/sh\nexit 0\n' > "${fake_python}"
chmod +x "${fake_python}"

# Extract find_pcbnew_python (from its definition to the closing brace at
# column 0) so the test exercises the shipped function, not a copy of it.
extracted="${tmp}/find_pcbnew_python.sh"
sed -n '/^find_pcbnew_python() {/,/^}/p' "${SETUP}" > "${extracted}"
grep -q "SYNTH_TROUTING_PYTHON" "${extracted}" \
  || fail "find_pcbnew_python does not search SYNTH_TROUTING_PYTHON"
grep -q "SYNTH_PCB_ROUTER_PYTHON" "${extracted}" \
  || fail "find_pcbnew_python does not search SYNTH_PCB_ROUTER_PYTHON"
# shellcheck disable=SC1090
source "${extracted}"

# 1. A SYNTH_TROUTING_PYTHON interpreter is honoured ahead of the defaults.
unset KRT_PYTHON SYNTH_FREEROUTING_PYTHON || true
got="$(SYNTH_TROUTING_PYTHON="${fake_python}" find_pcbnew_python)" \
  || fail "find_pcbnew_python failed with SYNTH_TROUTING_PYTHON set"
[ "${got}" = "${fake_python}" ] \
  || fail "expected ${fake_python}, got '${got}'"
printf 'ok: SYNTH_TROUTING_PYTHON is honoured\n'

# 2. install_pcb_router's advice is honoured too: a
# SYNTH_PCB_ROUTER_PYTHON interpreter wins ahead of the defaults.
unset KRT_PYTHON SYNTH_FREEROUTING_PYTHON SYNTH_TROUTING_PYTHON || true
got="$(SYNTH_PCB_ROUTER_PYTHON="${fake_python}" find_pcbnew_python)" \
  || fail "find_pcbnew_python failed with SYNTH_PCB_ROUTER_PYTHON set"
[ "${got}" = "${fake_python}" ] \
  || fail "expected ${fake_python}, got '${got}'"
printf 'ok: SYNTH_PCB_ROUTER_PYTHON is honoured\n'

# 3. A nonexistent SYNTH_TROUTING_PYTHON is not trusted blindly: discovery
# falls through to the remaining candidates (or fails cleanly) rather than
# returning the bogus path.
set +e
got="$(SYNTH_TROUTING_PYTHON="${tmp}/does-not-exist" find_pcbnew_python)"
rc=$?
set -e
if [ "${got}" = "${tmp}/does-not-exist" ]; then
  fail "bogus SYNTH_TROUTING_PYTHON was returned as-is"
fi
printf 'ok: bogus SYNTH_TROUTING_PYTHON falls through (rc=%s, got %s)\n' \
  "${rc}" "${got:-<none>}"

printf 'setup-routing-engines interpreter discovery: ok\n'
