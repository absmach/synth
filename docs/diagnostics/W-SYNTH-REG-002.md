# W-SYNTH-REG-002 — Stale user registry part ignored

**Severity:** warning
**Stage:** registry load — tiered (`load_tiered` or `load_user_overlay`)

## What this means

A Tier-2 user-registry part has a lower `version` than the shipped Tier-1 part
with the same id. Synth ignores the stale overlay entry and keeps the shipped
revision active, so the old local data cannot shadow a newer reviewed part.
Other valid overlay entries and registry operations continue to work.

The warning reports the part id, both revisions, and the stale file path.
Strict registry loading (`--strict-registry`) treats this condition as an error.

## Suggested fix

1. If the local override is still needed, update it against the current shipped
   part and set its `version` to at least the shipped revision.
2. If the override is no longer needed, delete the stale Tier-2 file.
3. Run `synth registry doctor` to inspect registry warnings after updating it.

Do not raise the version without reviewing the part against the shipped
revision; the version field records compatibility, not just an acknowledgement.

## Example

```console
W-SYNTH-REG-002: ignoring stale user part `hirose_df40c_100ds_0v4_51` revision 0; shipped revision 1 remains active (at /home/you/.local/share/synth/registry/parts/connectors/hirose_df40c_100ds_0v4_51.synth.toml)
```
