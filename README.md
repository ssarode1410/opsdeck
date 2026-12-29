# OpsDeck — Local-First SRE Workbench (Rust)

**OpsDeck** is a single-binary **SRE Workbench** for Linux that combines **Day-2 Triage**, **Log & RCA Inspection**, **Pre-Flight Infra/CI Linting**, and **On-Call Chaos Drills** into one cohesive tool. It ships with both a 60 FPS **Desktop GUI** (`egui`) and a lightweight **Terminal TUI** (`ratatui`) backed by a shared core library (`src/lib.rs`).

## Screenshots

![OpsDeck Triage](docs/triage.png)

| Logs & RCA Inspector | Terminal TUI (`opsdeck-tui`) |
| :---: | :---: |
| ![Logs & RCA](docs/logs.png) | ![OpsDeck TUI](docs/tui.png) |

## Table of Contents

1. [Why OpsDeck](#why-opsdeck)
2. [Architecture](#architecture)
3. [Installation & Quick Start](#installation--quick-start)
4. [Module Guide & Workflows](#module-guide--workflows)
5. [Preflight Rule Reference](#preflight-rule-reference)
6. [On-Call Chaos Drills](#on-call-chaos-drills)
7. [Keyboard Shortcuts (TUI)](#keyboard-shortcuts-tui)
8. [Configuration, Cache & Output Paths](#configuration-cache--output-paths)
9. [Contributing & First PR Guide](#contributing--first-pr-guide)
10. [Troubleshooting](#troubleshooting)
11. [License](#license)

## Why OpsDeck

- **Zero cloud lock-in or brittle scrapers:** Talks directly to local `docker`, `kubectl` (with short timeouts), `systemctl`/`journalctl`, and files on disk.
- **One engine, two interfaces:** Beginners get visual cards, inline CPU/MEM bars, drag-and-drop logs, and clickable spike timelines; experienced engineers get a fast TUI and a headless CI gate.
- **Closed incident loop:** Spot a failing workload in Triage -> inspect or tail logs -> click an error spike on the timeline -> export `~/opsdeck-rca.md` -> validate fixes in Preflight.
- **Safe local practice:** Built-in break-fix scenarios train the Networking / Permissions / Capacity-Config triage mindset with persistent MTTR tracking.

## Architecture

```text
                    +-------------------------+
                    |       src/lib.rs        |
                    |  triage . logs . lint   |
                    |     drills . tests      |
                    +-------+---------+-------+
                            |         |
           +----------------+         +----------------+
           v                                           v
+---------------------+                     +-------------------------+
|    src/main.rs      |                     |  src/bin/opsdeck-tui.rs |
|  egui Desktop GUI   |                     |  ratatui TUI + CI Gate  |
|  (60 FPS OLED UI)   |                     |  (--preflight <dir>)    |
+---------------------+                     +-------------------------+
```

## Installation & Quick Start

### Prerequisites

- **Rust toolchain:** `rustc` and `cargo` (stable).
- **Optional for live targets:** `docker`, `kubectl`, and `systemd`/`journalctl`.

### Build & Run

```bash
cd ~/opsdeck

# 1. Run unit & lint checks
cargo test --lib
cargo clippy --all-targets

# 2. Desktop GUI (default)
cargo run --release

# 3. Terminal TUI
cargo run --release --bin opsdeck-tui

# 4. Headless CI Preflight Gate (exits 1 on HIGH findings)
cargo run --release --bin opsdeck-tui -- --preflight /path/to/infra-repo
```

### Optional: Install Binaries to `~/.local/bin`

```bash
cargo build --release --bins
mkdir -p ~/.local/bin
cp target/release/opsdeck target/release/opsdeck-tui ~/.local/bin/
```

## Module Guide & Workflows

### 1. Triage (Docker · K8s · Systemd)

- **Live discovery:** Scans local Docker containers (`docker ps -a` + `docker stats`), Kubernetes pods (`kubectl get pods -A --request-timeout=2s` + `kubectl top`), and failed `systemd` units.
- **Priority sorting:** Sorts unhealthy workloads to the top with inline CPU and MEM bars.
- **Actions:** Logs (tail snapshot), Tail -f (live stream), Events (`docker inspect` / `kubectl describe` / `systemctl status`), and Restart.
- **Demo fallback:** Click **Load Demo Cluster** to explore `CrashLoopBackOff`, `OOMKilled`, and `ImagePullBackOff` flows immediately.

### 2. Logs & RCA Inspector

- **Ingest:** Drag-and-drop any `.log` or `.json` file onto the GUI window, or enter a path and click **Open**.
- **Filtering:** Filter by severity (`All`, `Errors`, `Warn+`, `Info`) and regex using cached filter indices for smooth scrolling.
- **JSON Pretty:** Flatten structured JSON log lines into readable key/value pairs.
- **Clickable 24-bucket Error Spike Timeline:** Hover for approximate line ranges; click any bar to jump straight to that region.
- **RCA Export:** Click **Export Markdown RCA** to generate a structured incident report at `~/opsdeck-rca.md`.

### 3. Preflight Linter

- **Recursive scanning:** Scans `.tf`, `.yaml`/`.yml`, CI workflows (GitHub Actions, Azure Pipelines, GitLab CI), and `Dockerfile*` files while skipping `.git`, `target`, `node_modules`, and `.terraform`.
- **Risk filtering & CI gate:** Filter findings by High, Medium, or Low risk in the GUI, or run `--preflight <dir>` in CI to block merges on `HIGH` issues.

### 4. On-Call Chaos Drills

- **Isolated incidents:** Spins up local Linux or Docker incidents with a live MTTR stopwatch.
- **Tiered hints:** Provides 3 progressive hints per drill (Networking, Permissions, Capacity / Config) and a **Copy command** button.
- **Persistence:** Verifies your fix and saves personal-best MTTR scores to `~/.config/opsdeck/scores.json`.

## Preflight Rule Reference

| Rule | Severity | Target | What It Flags |
| :--- | :--- | :--- | :--- |
| `SEC-001` | High | All scanned files | Potential hardcoded credentials, tokens, or AWS keys |
| `TF-NET-001` | High | Terraform (`.tf`) | Open `0.0.0.0/0` CIDR blocks |
| `TF-ENC-001` | High | Terraform (`.tf`) | Storage encryption explicitly disabled |
| `TF-PUB-001` | High | Terraform (`.tf`) | Publicly accessible / `public-read` exposure |
| `K8S-SEC-002` | High | Kubernetes YAML | `privileged: true` containers |
| `CI-SEC-002` | High | CI workflows | `pull_request_target` usage requiring review |
| `IMG-001` | Medium | YAML / Dockerfile | Unpinned `:latest` image tags |
| `K8S-SEC-003` | Medium | Kubernetes YAML | `runAsUser: 0` (root) |
| `K8S-RES-001` | Medium | Kubernetes YAML | Missing CPU/memory `resources.limits` |
| `CI-SEC-001` | Medium | CI workflows | Mutable branch refs (`@main` / `@master`) |
| `DOC-SEC-001` | Medium | Dockerfile | Missing `USER` instruction |
| `K8S-OPS-001` | Low | Kubernetes YAML | Missing readiness or liveness probes |

## On-Call Chaos Drills

- **`perm-lockout`:** Unreadable `service.conf` (`0000` permissions) in `/tmp/opsdeck-drills/app`
- **`stale-lock`:** Stale PID lockfile blocking worker startup in `/tmp/opsdeck-drills/worker`
- **`bad-upstream`:** Broken Nginx upstream port/syntax in `/tmp/opsdeck-drills/nginx`
- **`log-bloat`:** Rotated `*.log.old` buildup in `/tmp/opsdeck-drills/varlog`
- **`docker-oom`:** Container killed under a 32 MB memory cap (`opsdeck-drill-oom`)
- **`docker-crash`:** Immediate exit code 1 startup failure (`opsdeck-drill-api`)

## Keyboard Shortcuts (TUI)

| Key | Scope | Action |
| :--- | :--- | :--- |
| `1-4 / Tab` | Global | Switch between Triage, Logs, Preflight, and Drills |
| `j / k` or `Up / Down` | Lists / Logs | Move selection or scroll |
| `Enter` | Triage / Drills | Inspect logs (Triage) or start incident (Drills) |
| `i / Esc` | Triage | Toggle Events & Inspect overlay |
| `R / r` | Triage | Restart selected workload (`R`) or refresh list (`r`) |
| `f / p / e` | Logs | Cycle severity (`f`), toggle JSON pretty (`p`), export RCA (`e`) |
| `v / h` | Drills | Verify fix (`v`) or reveal next hint (`h`) |
| `q` | Global | Quit |

## Configuration, Cache & Output Paths

- **`~/.config/opsdeck/scores.json`:** Saved personal-best MTTR times per drill.
- **`~/opsdeck-rca.md`:** Exported Markdown incident report.
- **`/tmp/opsdeck-drills/`:** Sandboxed workspaces for local break-fix drills.

## Contributing & First PR Guide

1. **Branch:** Fork the repo and create a branch (`git checkout -b feat/sarif-output`).
2. **Shared core:** Put shared logic in `src/lib.rs` and add unit tests under `#[cfg(test)]`.
3. **Quality gate:** Run `cargo clippy --all-targets -- -D warnings` and `cargo test --lib`.
4. **Pull request:** Reference the module (Triage, Logs, Preflight, or Drills) and include verification notes.

### Good First Issues

- [ ] Add `--format json` / SARIF output to `opsdeck-tui --preflight`
- [ ] Add pause/resume and auto-scroll lock for live container log tails
- [ ] Add `kind` / Kubernetes chaos drill scenarios
- [ ] Expand tests for `logs::format_log_text` and `preflight` CI rules

## Troubleshooting

- **Offline `kubectl` feels slow:** OpsDeck passes `--request-timeout=2s`, but verify your `KUBECONFIG` context if a VPN/proxy hangs.
- **Docker actions fail with permission denied:** Ensure your user is in the `docker` group or test with **Load Demo Cluster**.
- **No `systemd` failures shown:** Normal on a healthy host; use **On-Call Drills** to simulate local failures.

## License

MIT License
