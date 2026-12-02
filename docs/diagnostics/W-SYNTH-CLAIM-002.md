# W-SYNTH-CLAIM-002 — experimental claim

A board declares a safety or reliability claim marked `experimental`:

```synth
claim "iec61508_sil3" experimental
```

Validation warns that Synth cannot support the claim. The package remains
untrusted and must not be presented as certified or production-ready. The
release manifest records the claim and `experimental: true`.

A claim without `experimental` is `E-SYNTH-CLAIM-001`.
