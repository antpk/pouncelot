# Command line

[Back to the README](../README.md)

## Running

```bash
# Native binary or AppImage
pouncelot

# Mock capture (no hardware or network needed)
POUNCELOT_MOCK=1 pouncelot
```

## Command-Line Options and Subcommands

| Option / Command | Description |
|---|---|
| `--list-devices` | List detected V4L2 capture devices and exit |
| `--generate-config` | Write a commented sample config (never overwrites an existing file) and exit |
| `--source <name\|number>` | Start on this active source (name or 1-based number); feed switches are not saved to `state.yaml` |
| `--benchmark` | Run a pipeline latency benchmark and exit (needs the `benchmark` feature, enabled by default) |
| `--fps <N>` | Target frame rate for `--benchmark` (default: `30`) |
| `--duration <N>` | Duration in seconds for `--benchmark` (default: `5.0`) |
| `pair <host[:port]>` | Pair with a Sunshine/GameStream host (default port `47989`) and exit. Must come first |
| `-h`, `--help` | Print help text and exit |
| `-V`, `--version` | Print the program version and exit |

## Environment Variables

| Variable | Effect |
|---|---|
| `POUNCELOT_CONFIG` | Path to config file (overrides default) |
| `POUNCELOT_MOCK` | Any value enables mock capture (no real devices) |
| `POUNCELOT_LIVE_SOURCES` | Set to `0` so source changes saved in Settings need a restart |
| `POUNCELOT_STARTUP_BENCHMARK` | Set to `1` to run conversion benchmarks at startup |
| `POUNCELOT_HOME` | Absolute folder for settings and logs on Windows/macOS (ignored on Linux) |
| `INCUS_CONF` | Overrides the Incus client config folder (default `~/.config/incus`; on Windows `%AppData%\incus` and on macOS `~/Library/Application Support/incus`, or `.config/incus` in your user folder if only that one is set up) |
| `RUST_LOG` | Log level filter (`info`, `debug`, etc.). Windows/macOS apps started without a terminal default to `info` in `pouncelot.log`. |

## Benchmark Mode

```bash
RUST_LOG=info POUNCELOT_MOCK=1 pouncelot --benchmark --fps 60 --duration 5.0
```

Both the human-readable table and the JSON summary (`min_ms`, `max_ms`, `mean_ms`, `p50_ms`, `p95_ms`, `p99_ms`, `sample_count`, `target_met`) are logged via `log::info!`, so set `RUST_LOG=info` to see them. Exit code is `0` when `p99_ms <= 15.0`, or `1` otherwise (or on error).
