# Electrical report (`synth electrical-report`)

`synth electrical-report` judges whether a design is electrically viable. It
gathers three kinds of evidence into one versioned report:

- Rule checks of the netlist and the registry, computed by Synth.
- Findings of `synth validate` (ERC) and, for a routed board, of the routed
  design-rule checks.
- Measurements from the design's SPICE testbench, when you run it.

Each check gives a value, a limit and a margin where one is computed. Each
check also names the rule, standard, datasheet field or model it uses.

Note: A check that lacks data, a model or a person's judgement is `unknown`.
It is never `pass`.

## Run the report

1. Compile and report the design:

   ```sh
   synth electrical-report examples/sensor_logger/sensor_logger.synth
   ```

2. Add the routed board to judge impedance, trace current, IR drop and
   voltage clearance:

   ```sh
   synth electrical-report board.synth --board board.kicad_pcb
   ```

3. Run the testbench sidecar, `<design>.sim.toml`, in ngspice:

   ```sh
   synth electrical-report board.synth --simulate --sim-timeout 60
   ```

4. Add `--json` to print the report as one JSON object.

The exit code gives the verdict:

| Exit code | State          | Meaning                                              |
|-----------|----------------|------------------------------------------------------|
| 0         | `pass`         | Every check passed.                                  |
| 1         | `issues`       | At least one check failed.                           |
| 1         | `not_compiled` | The design did not compile. No check ran.            |
| 3         | `incomplete`   | Nothing failed, and at least one check is `unknown`. |

Note: A `not_compiled` report has an empty `checks` list. Its
`diagnostics` field holds the compile errors, and `missing` says what to
fix.

## Read the JSON

The format is `synth-electrical-report/1`. The top level holds these fields:

| Field          | Content                                                          |
|----------------|------------------------------------------------------------------|
| `design`       | Name, revision and hashes of the evidence (see below).           |
| `state`        | `pass`, `issues`, `incomplete` or `not_compiled`.                |
| `counts`       | Checks by state: `pass`, `fail`, `unknown` and `total`.          |
| `checks`       | One entry per check.                                             |
| `power_budget` | Total and known power, power per rail and per part, and what is missing. |
| `coverage`     | Per category: what is supported, what is not, and what it needs. |

Each check holds these fields:

| Field         | Content                                                           |
|---------------|-------------------------------------------------------------------|
| `id`          | Stable identifier, such as `design:regulator-heat:U1`.            |
| `category`    | `power`, `derating`, `signal` or `simulation`.                    |
| `state`       | `pass`, `fail` or `unknown`.                                      |
| `evidence`    | `rule` for a computed or ERC result, `simulation` for a measure.  |
| `value`, `limit`, `margin`, `unit` | The figures, when computed. A negative margin fails. |
| `subject`     | The `component`, `net` or list of `components` the check is about. |
| `inputs`      | The figures the rule used.                                        |
| `source`      | The `rule`, and the `code`, `standard`, `datasheet` or `model`.   |
| `assumptions` | What the rule took as given.                                      |
| `missing`     | What you must add or judge to settle an `unknown` check.          |
| `location`    | The source line, when the check is about one declaration.         |

Tip: Use `missing` as a to-do list. Each entry says what to declare or
review.

## Hashes and stale evidence

The `design` object binds the report to its inputs:

- `source_sha256`: the design source.
- `netlist_sha256`: the compiled netlist.
- `registry_sha256` and `parts`: each registry entry the design uses.
- `models`: each SPICE model file the parts name.
- `testbench` and `board`: the testbench and the routed board, when used.
- `erc_config`: the `<design>.synth.erc.toml` sidecar the ERC findings
  used, when the design has one.
- `evidence_sha256`: the compiler version (`compiler.version`) and all of
  the above together.

A simulated check carries the testbench hash in `source.model`. When any
input or the compiler version changes, `evidence_sha256` changes. Treat a
stored report with a different hash as stale.

## Supported checks

| Check                        | Category | Rule                                                        |
|------------------------------|----------|-------------------------------------------------------------|
| Regulator load current       | power    | Load at most 80 % of the registry `max_current_ma`.         |
| Regulator input voltage      | power    | Input within the registry `min_voltage_v` and `max_voltage_v`. |
| Reverse-polarity protection  | power    | A series diode, P-channel MOSFET, ideal diode or fuse with a TVS on each supply input. |
| Decoupling                   | power    | A capacitor on each power pin, as many and as large as `required_decoupling` asks, within `max_distance_mm` on a placed board. |
| Power budget                 | power    | Resistor, LED, load and linear-regulator dissipation per rail. |
| Regulator heat               | derating | (Vin - Vout) x Iload against the registry `max_power_mw`.   |
| Ceramic capacitor voltage    | derating | Class II at most 50 %, Class I at most 80 %, of the stated rating. |
| Ceramic capacitor DC bias    | derating | Always `unknown`: the registry has no DC-bias curves.       |
| Resistor power               | derating | V^2/R or I^2 x R at most 50 % of the stated rating.         |
| ESD protection               | signal   | A TVS or ESD part on each connector net (IEC 61000-4-2).    |
| ERC findings                 | all      | Every error and warning from `synth validate`. A code without its own title is an "ERC finding", filed by its prefix, else under power. |
| Routed checks                | power, signal | Impedance, trace current, IR drop, return vias and voltage clearance on the `--board` file. |
| Simulated measures           | simulation | Each testbench measure against its limits.                |

Note: A rating comes from the source (`voltage "25V"`, `power_rating
"0.1W"`) or from a specific part in the registry. A generic part's family
rating is not used.

Note: Voltage clearance is judged only on nets above 15 V. Below that, the
fab's minimum clearance, which the routed DRC already holds, is the larger
spacing.

Note: An ERC error fails, whatever its code, so a design that `synth
validate` refuses never passes. An ERC warning is `unknown`, for a person
to judge. A waived finding is `pass` and carries the waiver reason.

Note: A 0 ohm resistor (`0R`) is a link. The power budget passes on what
is drawn behind it, as through a ferrite, and it gets no power check.

## What still needs other tools

The report does not prove these. Use the tool given.

| Not covered                                                   | Needs                    |
|---------------------------------------------------------------|--------------------------|
| Switching-regulator efficiency, ripple and loop stability     | Bench validation         |
| Inrush, hot-plug and power sequencing                         | Bench validation         |
| PDN impedance, plane resonance and load transients            | External SI/PI analysis  |
| Eye diagrams, jitter, channel loss and field-solver impedance | External SI/PI analysis  |
| ESD levels, clamping performance and EMI                      | Compliance testing       |
| Junction temperature and thermal behaviour in an enclosure    | Expert review, bench     |
| Ceramic DC-bias capacitance loss                              | Datasheet review         |
| Transient and surge ratings                                   | Expert review            |
| Parts without a SPICE model, corners and Monte Carlo runs     | Bench validation         |

Note: A `pass` means the stated rule holds on the stated data. It does not
replace bench validation or a hardware engineer's review.
