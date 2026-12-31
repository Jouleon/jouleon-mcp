# Changelog

All notable changes to `jouleon-mcp` are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.13.0] - 2026-12-31

### Added

- `circuit_losses` of jouleon-ai 3.24.0 gives the temperatures over time of a thermal network without semiconductor,
  alone or next to a circuit; heat capacity and heat source have a second pin.

### Changed

- Pin jouleon-ai 3.24.0 and jouleon-library 5.0.2.

## [3.12.1] - 2026-12-30

### Changed

- Pin jouleon-ai 3.23.1 and jouleon-library 5.0.1: faster circuit simulation, same results.

## [3.12.0] - 2026-12-29

### Added

- New inputs of the tools of jouleon-ai 3.23.0: `freewheel` of a MOSFET (freewheeling device of the E_on test, second
  turn-on energy, `recovery_free`), `recovery` of a diode, `e_on_diode` of `import_plecs_model` (jouleon/jouleon#466).
- The results name per switch how the turn-on energy fits the freewheeling device (`turn_on`) and warn about a mismatch.

### Changed

- Pin the building blocks of Jouleon 3.17.2 (project format 23).

## [3.11.0] - 2026-12-29

### Added

- New inputs of the tools of jouleon-ai 3.22.0: `e_on_tc` and `e_off_tc` of a MOSFET, `c_oss` of the flyback, `l_lk` of the
  push-pull, `method` of the CLLC and the bidirectional CLL.

### Changed

- Losses of the CLLC, bidirectional CLL, push-pull and flyback follow jouleon-core 4.0.0.
- Pin the building blocks of Jouleon 3.17.1 (project format 22).

## [3.10.0] - 2026-12-29

### Added

- Tool `circuit_frequency_response` (Bode data, input and output impedance, loop gain with margins of an own circuit,
  jouleon/jouleon#427) of jouleon-ai 3.21.0. The circuit tools take thyristors with a firing angle (#426) and controllers
  that set frequency, phase shift, switch states and comparator thresholds (#425).

### Changed

- Project files have format 21 (jouleon-io 12.0.0).

## [3.9.2] - 2026-12-29

### Changed

- Pin jouleon-ai 3.20.2 and library 3.8.4.

## [3.9.1] - 2026-12-29

### Changed

- Pin jouleon-library 3.8.3 and jouleon-ai 3.20.1.

## [3.9.0] - 2026-12-28

### Added

- Tools `circuit_losses` (losses and junction temperatures of an own circuit, also over time, with a drawn thermal
  network) and `nonlinear_characteristic` (inductor that saturates, capacitor that depends on the voltage) of
  jouleon-ai 3.20.0 (jouleon/jouleon#421 to #424).

### Changed

- Project files have format 20 (jouleon-io 11.0.0).

## [3.8.1] - 2026-12-28

### Fixed

- A calculation ends when the client cancels its request or closes the connection (#23).

### Changed

- Pin jouleon-ai 3.19.0.

## [3.8.0] - 2026-12-28

### Added

- `radiated_emission` takes currents from the circuit of a project (jouleon-ai 3.18.0).

### Changed

- Project files have format 19 (jouleon-io 10.0.0).

## [3.7.0] - 2026-12-28

### Added

- Tool `radiated_emission` (jouleon-ai 3.17.0): estimate of the radiated emission of cables and loops at 1 m,
  3 m and 10 m, allowed current and field strength next to limits.

### Changed

- Project files have format 18 (jouleon-io 9.0.0).

## [3.6.0] - 2026-12-28

### Added

- Tools `signal_analysis` and `field2d_stray_field` (jouleon-ai 3.16.0): harmonics, THD and power factor
  next to the limits for mains currents, and the stray field of conductors and coils.
- `conducted_emission` calculates sine PWM, PFC and mains rectifiers with a receiver.

## [3.5.0] - 2026-12-28

### Added

- Tools `emc_filter_response`, `emc_filter_design` and `emc_trade_off` (jouleon-ai 3.15.0): frequency
  response of a drawn EMC filter, design of a filter for the limits, disturbance against switching
  losses.
- `conducted_emission` calculates IGBTs with real edges, junction temperatures and the losses of
  passive parts.

## [3.4.0] - 2026-12-27

### Added

- Tool `conducted_emission` (jouleon-ai 3.14.0): disturbance voltage of a drawn converter at an
  artificial network from 150 kHz to 30 MHz, with margins to limits.

## [3.3.1] - 2026-12-27

### Security

- The HTTP server limits what clients can take: 128 open connections, 100 open sessions, 30 s for
  the header of a request. When the system refuses a new connection, the server goes on instead of
  ending.
- README: pass the token in `JOULEON_MCP_TOKEN` rather than with `--token`, which other users of the
  machine can see in the list of processes.
- jouleon-ai 3.13.1: checked paths of file tools, limits for the memory of circuit runs.

## [3.3.0] - 2026-12-27

### Added

- Tool `schematic_create` (jouleon-ai 3.13.0): a new circuit, as the `circuit` object of
  `transient_simulate` or as SPICE text, becomes a placed schematic with voltage probes. It saves
  nothing.
- Prompt `new_circuit`: from a description to a simulated circuit and its schematic file.

### Changed

- The server instructions say how to create a new circuit.
- README: ready-made packages and the step-by-step guide for Claude come first.

## [3.2.0] - 2026-12-26

### Added

- Tool `propose_schematic` (jouleon-ai 3.12.0): a client that sees a picture of a hand-drawn circuit
  reports parts, writing and connections and gets an unconfirmed schematic with open questions
  (jouleon/jouleon#408). It saves nothing.

## [3.1.15] - 2026-12-25

### Changed

- Pin jouleon-ai 3.11.1: `full_bridge_losses` calculates with a large leakage inductance that it refused
  before.

## [3.1.14] - 2026-12-25

### Changed

- Pin jouleon-ai 3.11.0: `evaluate_project` returns the output capacitor (RMS current, ESR loss,
  ripple) and the inductor of more topologies, `magnetics_design` accepts the boost excitation.

## [3.1.13] - 2026-12-25

### Changed

- Pin jouleon-ai 3.10.1: the template schematics show the output capacitor of the project.

## [3.1.12] - 2026-12-24

### Changed

- Pin jouleon-ai 3.10.0 and jouleon-library 3.3.0: the MOSFETs G3R40MT12K and G3F25MT06K.

## [3.1.11] - 2026-12-24

### Changed

- Pin jouleon-ai 3.9.0: new tools `double_pulse_test` and `switching_edge` (switching with a real
  MOSFET model). They read and write no files.

## [3.1.10] - 2026-12-24

### Changed

- Pin jouleon-ai 3.8.0: new tool `import_plecs_model` (values of a PLECS thermal model of a
  MOSFET). It reads a local file named by the client and writes nothing.

## [3.1.9] - 2026-12-24

### Changed

- Pin jouleon-ai 3.7.0: new tool `controller_design` (gains and margins of a PI or PID voltage
  controller), and `schematic_simulate` with a controller evaluates load steps (`controller.steps`).

## [3.1.8] - 2026-12-23

### Changed

- Pin jouleon-ai 3.6.0: `schematic_simulate` takes a `controller`, a script that closes the control
  loop. The names of the tools stay the same.

## [3.1.7] - 2026-12-23

### Changed

- Pin jouleon-ai 3.5.1.

## [3.1.6] - 2026-12-23

### Changed

- Pin jouleon-ai 3.5.0. The tools stay the same.

## [3.1.5] - 2026-12-23

### Changed

- Pin jouleon-ai 3.4.0. The tools stay the same.

## [3.1.4] - 2026-12-22

### Changed

- Pin jouleon-ai 3.3.0. The tools stay the same: its new app actions are only for the assistant in
  the app.

## [3.1.3] - 2026-12-22

### Changed

- Pin jouleon-ai 3.2.1 (on jouleon-vcs 3.0.2), so that every repository above links one
  jouleon-vcs. No code change.

## [3.1.2] - 2026-12-21

### Changed

- Pin jouleon-ai 3.2.0: the server offers the new tools `lc_from_parameters` (inductance or
  capacitance from physical parameters) and `converter_filter_design` (filter L and C_out for
  ripple targets). No code change; `tests/protocol.rs` calls both through MCP.

## [3.1.1] - 2026-12-20

### Changed

- Pin jouleon-ai 3.1.1 and jouleon-library 3.1.1 (on jouleon-core 3.1.0), so that every
  repository above links one jouleon-core for release v3.0.0 of Jouleon. No code change.

## [3.1.0] - 2026-12-20

### Added

- Tool `workspace_changes_since_tag` of `jouleon-ai` 3.1.0 (Git support G6, jouleon/jouleon#357):
  what changed in a Jouleon Git workspace since a released version. Read only.

### Changed

- Pins `jouleon-ai` and `jouleon-library` 3.1.0.

## [3.0.0] - 2026-12-20

### Changed

- Moved out of the Jouleon monorepo into its own repository `jouleon/jouleon-mcp`, with its full
  history (multi-repo split, step R4, jouleon/jouleon#323). The code equals `jouleon-mcp` 2.17.1
  of the monorepo (main 3db38d9); the major version marks the new way the crate is obtained (Git
  tag of this repo instead of a path in the monorepo).
