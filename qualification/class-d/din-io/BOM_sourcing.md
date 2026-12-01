# BOM sourcing (SYN-409)

Generated from the component list and the registry. **No live distributor
query was run.** `mpn`/`lcsc_pn` are the registry's recorded identity; stock,
lifecycle and price are not verified.

| Refdes | Part | MPN | LCSC | Alternate |
| --- | --- | --- | --- | --- |
| J1 | jst_b2b_xh_a_2pin | B2B-XH-A | registry | none recorded |
| F1 | mf_msmf110_33x | MF-MSMF110/33X | registry | none recorded |
| D1 | ss36 | SS36 | registry | none recorded |
| D2 | smbj30a | SMBJ30A | registry | none recorded |
| U1 | lmr38010 | LMR38010SDDAR | registry | none recorded |
| U2 | lp5907_3v3 | LP5907MFX-3.3 | registry | none recorded |
| U3 | stm32g030k8_lqfp32 | STM32G030K8T6 | registry | none recorded |
| U4 | mcp6022_dual | MCP6022-I/P | registry | none recorded |
| U5 | thvd1450d | THVD1450D | registry | none recorded |
| Q_DO*_P | p_mosfet_dmp3098l | DMP3098L-7 | C150492 | none recorded |
| Q_DO*_N | npn_bjt_2n3904 | 2N3904 | registry | none recorded |
| R_* / C_* | generic 0603/1206 | see registry | registry | multiple values; no second source recorded per line |
| F_DO* | mf_msmf110_33x | MF-MSMF110/33X | registry | none recorded |
| J2/J3/J4/J6/J7/J8/J9/J10 | headers | generic header | registry | none recorded |

Every non-passive line without an alternate is an open sourcing finding. The
board uses a 24 V rail, so any replacement PTC must keep Vmax >= 24 V and the
1.1 A hold current; the 16 V polyfuse variants in the registry are not
interchangeable.
