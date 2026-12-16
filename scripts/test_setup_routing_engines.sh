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

# 4. The FreeRouting JAR is mirrored to the conventional data directory
# resolve_jar searches, so a fresh worktree finds it with no env set.
extracted_jar="${tmp}/ensure_conventional_jar.sh"
sed -n '/^ensure_conventional_jar() {/,/^}/p' "${SETUP}" > "${extracted_jar}"
grep -q "cmp -s" "${extracted_jar}" \
  || fail "ensure_conventional_jar does not compare before copying"
# The extracted function reports through info/warn, defined by the setup
# script itself; stub them so the extraction can run standalone.
info() { printf '  %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
# shellcheck disable=SC1090
source "${extracted_jar}"
mkdir -p "${tmp}/checkout" "${tmp}/data/freerouting"
printf 'PKfake-jar' > "${tmp}/checkout/freerouting-2.6.0.jar"
ensure_conventional_jar "${tmp}/checkout/freerouting-2.6.0.jar" \
  "${tmp}/data/freerouting/freerouting-2.6.0.jar"
cmp -s "${tmp}/checkout/freerouting-2.6.0.jar" \
  "${tmp}/data/freerouting/freerouting-2.6.0.jar" \
  || fail "the conventional JAR copy does not match the checkout JAR"
# And the reverse direction (conventional -> checkout) used when only the
# data directory has the JAR.
rm -f "${tmp}/checkout/freerouting-2.6.0.jar"
ensure_conventional_jar "${tmp}/data/freerouting/freerouting-2.6.0.jar" \
  "${tmp}/checkout/freerouting-2.6.0.jar"
[ -f "${tmp}/checkout/freerouting-2.6.0.jar" ] \
  || fail "the checkout JAR was not restored from the conventional copy"
printf 'ok: FreeRouting JAR mirrors between checkout and conventional dir\n'

# 5. The mirrored helper set is closed under sibling references: the SES
# pipeline shells out to freeroute_postprocess.py beside the entry helper,
# so a mirror without it routes the board and then crashes on the
# post-process step (seen live with fastroute/oxitrace/freerouting).
grep -q 'SYNTH_HELPER_SCRIPTS="[^"]*freeroute_postprocess\.py' "${SETUP}" \
  || fail "SYNTH_HELPER_SCRIPTS does not mirror freeroute_postprocess.py"
grep -q 'SYNTH_HELPER_SCRIPTS="[^"]*import_freerouting_ses_text\.py' "${SETUP}" \
  || fail "SYNTH_HELPER_SCRIPTS does not mirror import_freerouting_ses_text.py"
printf 'ok: helper mirror set includes the SES pipeline siblings\n'

printf 'setup-routing-engines interpreter discovery: ok\n'
