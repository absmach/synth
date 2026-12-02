# E-SYNTH-CLAIM-001 — unsupported safety or reliability claim

A board declares a claim such as

```synth
claim "iec61508_sil3"
```

Synth supports no functional-safety or reliability standard. It has no FMEDA,
no diagnostic-coverage calculation, no PFH/PFD budget, no common-cause
analysis and no certification path, so it cannot produce the evidence the
claim requires. The claim is rejected at validation, before routing or export.

Mark the claim `experimental` to keep the package as an untrusted draft with
`W-SYNTH-CLAIM-002`; that is a warning, not acceptance.

```synth
claim "iec61508_sil3" experimental
```
