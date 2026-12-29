pub mod triage {
    use std::collections::HashMap;
    use std::process::{Child, Command, Stdio};

    #[derive(Clone, Debug)]
    pub struct Workload {
        pub id: String,
        pub name: String,
        pub source: String, // "Docker", "K8s", "Systemd"
        pub namespace: String,
        pub status: String,
        pub detail: String,
        pub cpu: String,
        pub mem: String,
        pub healthy: bool,
    }

    pub fn scan_all() -> (Vec<Workload>, String) {
        let mut items = Vec::new();
        let mut sources = Vec::new();

        // 1. Docker containers + live CPU/RAM stats
        if let Ok(out) = Command::new("docker")
            .args([
                "ps",
                "-a",
                "--format",
                "{{.ID}}\t{{.Names}}\t{{.Status}}\t{{.Image}}",
            ])
            .output()
        {
            if out.status.success() {
                sources.push("Docker");
                let mut stats_map: HashMap<String, (String, String)> = HashMap::new();
                if let Ok(st) = Command::new("docker")
                    .args([
                        "stats",
                        "--no-stream",
                        "--format",
                        "{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}",
                    ])
                    .output()
                {
                    if st.status.success() {
                        for line in String::from_utf8_lossy(&st.stdout).lines() {
                            let p: Vec<&str> = line.split('\t').collect();
                            if p.len() >= 3 {
                                let mem_short = p[2].split('/').next().unwrap_or(p[2]).trim();
                                stats_map.insert(
                                    p[0].to_string(),
                                    (p[1].trim().to_string(), mem_short.to_string()),
                                );
                            }
                        }
                    }
                }

                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let parts: Vec<&str> = line.split('\t').collect();
                    if parts.len() >= 4 {
                        let status = parts[2].to_string();
                        let sl = status.to_lowercase();
                        let healthy = sl.starts_with("up")
                            && !sl.contains("unhealthy")
                            && !sl.contains("restarting");
                        let (cpu, mem) = stats_map
                            .get(parts[0])
                            .cloned()
                            .unwrap_or_else(|| ("—".into(), "—".into()));
                        items.push(Workload {
                            id: parts[0].to_string(),
                            name: parts[1].to_string(),
                            source: "Docker".into(),
                            namespace: "local".into(),
                            status,
                            detail: parts[3].to_string(),
                            cpu,
                            mem,
                            healthy,
                        });
                    }
                }
            }
        }

        // 2. Kubernetes pods + kubectl top metrics
        if let Ok(out) = Command::new("kubectl")
            .args(["get", "pods", "-A", "--no-headers", "--request-timeout=2s"])
            .output()
        {
            if out.status.success() {
                sources.push("K8s");
                let mut top_map: HashMap<String, (String, String)> = HashMap::new();
                if let Ok(top) = Command::new("kubectl")
                    .args(["top", "pods", "-A", "--no-headers", "--request-timeout=2s"])
                    .output()
                {
                    if top.status.success() {
                        for line in String::from_utf8_lossy(&top.stdout).lines() {
                            let c: Vec<&str> = line.split_whitespace().collect();
                            if c.len() >= 4 {
                                top_map.insert(
                                    format!("{}/{}", c[0], c[1]),
                                    (c[2].to_string(), c[3].to_string()),
                                );
                            }
                        }
                    }
                }

                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let cols: Vec<&str> = line.split_whitespace().collect();
                    if cols.len() >= 5 {
                        let status = cols[3].to_string();
                        let restarts = cols[4];
                        let healthy = status == "Running" || status == "Completed";
                        let key = format!("{}/{}", cols[0], cols[1]);
                        let (cpu, mem) = top_map
                            .get(&key)
                            .cloned()
                            .unwrap_or_else(|| ("—".into(), "—".into()));
                        items.push(Workload {
                            id: cols[1].to_string(),
                            name: cols[1].to_string(),
                            source: "K8s".into(),
                            namespace: cols[0].to_string(),
                            status,
                            detail: format!("Ready {} | Restarts {}", cols[2], restarts),
                            cpu,
                            mem,
                            healthy,
                        });
                    }
                }
            }
        }

        // 3. Failed systemd units on Linux
        if let Ok(out) = Command::new("systemctl")
            .args(["--failed", "--no-legend", "--no-pager", "--plain"])
            .output()
        {
            if out.status.success() {
                sources.push("Systemd");
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let cols: Vec<&str> = line.split_whitespace().collect();
                    if cols.len() >= 4 {
                        items.push(Workload {
                            id: cols[0].to_string(),
                            name: cols[0].to_string(),
                            source: "Systemd".into(),
                            namespace: "host".into(),
                            status: format!("{}/{}", cols[2], cols[3]),
                            detail: cols[4..].join(" "),
                            cpu: "—".into(),
                            mem: "—".into(),
                            healthy: false,
                        });
                    }
                }
            }
        }

        items.sort_by(|a, b| a.healthy.cmp(&b.healthy).then_with(|| a.name.cmp(&b.name)));

        let summary = if sources.is_empty() {
            "No local Docker/K8s/Systemd targets detected (click 'Load Demo Cluster' to preview)".into()
        } else {
            let bad = items.iter().filter(|w| !w.healthy).count();
            format!(
                "Connected: {} | {} workloads ({} unhealthy)",
                sources.join(", "),
                items.len(),
                bad
            )
        };
        (items, summary)
    }

    pub fn demo_workloads() -> Vec<Workload> {
        vec![
            Workload {
                id: "demo-1".into(),
                name: "payments-api-7f8b9c".into(),
                source: "K8s".into(),
                namespace: "prod".into(),
                status: "CrashLoopBackOff".into(),
                detail: "Ready 0/1 | Restarts 14 (OOMKilled)".into(),
                cpu: "420m".into(),
                mem: "512Mi".into(),
                healthy: false,
            },
            Workload {
                id: "demo-2".into(),
                name: "nginx-ingress-proxy".into(),
                source: "Docker".into(),
                namespace: "local".into(),
                status: "Up 2 hours (unhealthy)".into(),
                detail: "nginx:1.27-alpine".into(),
                cpu: "18.4%".into(),
                mem: "94MiB".into(),
                healthy: false,
            },
            Workload {
                id: "demo-3".into(),
                name: "worker-queue-consumer".into(),
                source: "K8s".into(),
                namespace: "prod".into(),
                status: "ImagePullBackOff".into(),
                detail: "Ready 0/1 | Restarts 0".into(),
                cpu: "0m".into(),
                mem: "0Mi".into(),
                healthy: false,
            },
            Workload {
                id: "demo-4".into(),
                name: "postgres-primary".into(),
                source: "Docker".into(),
                namespace: "local".into(),
                status: "Up 4 days (healthy)".into(),
                detail: "postgres:16-alpine".into(),
                cpu: "2.1%".into(),
                mem: "162MiB".into(),
                healthy: true,
            },
        ]
    }

    pub fn restart_workload(w: &Workload) -> Result<String, String> {
        if w.id.starts_with("demo-") {
            return Ok(format!("Demo: restarted {}", w.name));
        }
        let out = match w.source.as_str() {
            "Docker" => Command::new("docker").args(["restart", &w.id]).output(),
            "K8s" => Command::new("kubectl")
                .args(["delete", "pod", "-n", &w.namespace, &w.name])
                .output(),
            "Systemd" => Command::new("systemctl").args(["restart", &w.name]).output(),
            _ => return Err("Unsupported source".into()),
        }
        .map_err(|e| format!("Restart command failed: {e}"))?;

        if out.status.success() {
            Ok(format!("Restarted {} ({})", w.name, w.source))
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn inspect_events(w: &Workload) -> Result<String, String> {
        if w.id.starts_with("demo-") {
            return Ok(format!(
                "Workload: {} ({}/{})\nStatus: {}\n\nRecent Events:\n  Warning  OOMKilling  2m  kubelet  Memory cgroup out of memory: Killed process (payments-api)\n  Warning  BackOff     1m  kubelet  Back-off restarting failed container\n  Warning  Unhealthy   30s kubelet  Readiness probe failed: HTTP 503",
                w.name, w.source, w.namespace, w.status
            ));
        }
        match w.source.as_str() {
            "Docker" => {
                let out = Command::new("docker")
                    .args([
                        "inspect",
                        "--format",
                        "Container: {{.Name}}\nImage: {{.Config.Image}}\nStatus: {{.State.Status}}\nRunning: {{.State.Running}}\nOOMKilled: {{.State.OOMKilled}}\nExitCode: {{.State.ExitCode}}\nRestartCount: {{.RestartCount}}\nError: {{.State.Error}}\nStartedAt: {{.State.StartedAt}}",
                        &w.id,
                    ])
                    .output()
                    .map_err(|e| format!("docker inspect error: {e}"))?;
                if out.status.success() {
                    Ok(String::from_utf8_lossy(&out.stdout).to_string())
                } else {
                    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
                }
            }
            "K8s" => {
                let out = Command::new("kubectl")
                    .args(["describe", "pod", "-n", &w.namespace, &w.name, "--request-timeout=4s"])
                    .output()
                    .map_err(|e| format!("kubectl describe error: {e}"))?;
                if out.status.success() {
                    let full = String::from_utf8_lossy(&out.stdout);
                    if let Some(idx) = full.find("Events:") {
                        Ok(full[idx..].to_string())
                    } else {
                        let tail: Vec<&str> = full.lines().rev().take(30).collect();
                        Ok(tail.into_iter().rev().collect::<Vec<_>>().join("\n"))
                    }
                } else {
                    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
                }
            }
            "Systemd" => {
                let out = Command::new("systemctl")
                    .args(["status", &w.name, "--no-pager", "-n", "20"])
                    .output()
                    .map_err(|e| format!("systemctl status error: {e}"))?;
                Ok(String::from_utf8_lossy(&out.stdout).to_string())
            }
            _ => Err("Unsupported source".into()),
        }
    }

    pub fn fetch_logs(w: &Workload) -> Result<String, String> {
        if w.id.starts_with("demo-") {
            return Ok(crate::logs::sample_incident_log());
        }
        match w.source.as_str() {
            "Docker" => {
                let out = Command::new("docker")
                    .args(["logs", "--tail", "400", &w.id])
                    .output()
                    .map_err(|e| format!("docker logs error: {e}"))?;
                let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
                combined.push_str(&String::from_utf8_lossy(&out.stderr));
                Ok(combined)
            }
            "K8s" => {
                let out = Command::new("kubectl")
                    .args(["logs", "-n", &w.namespace, &w.name, "--tail=400"])
                    .output()
                    .map_err(|e| format!("kubectl logs error: {e}"))?;
                if out.status.success() {
                    Ok(String::from_utf8_lossy(&out.stdout).to_string())
                } else {
                    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
                }
            }
            "Systemd" => {
                let out = Command::new("journalctl")
                    .args(["-u", &w.name, "-n", "200", "--no-pager"])
                    .output()
                    .map_err(|e| format!("journalctl error: {e}"))?;
                Ok(String::from_utf8_lossy(&out.stdout).to_string())
            }
            _ => Err("Unsupported workload source".into()),
        }
    }

    pub fn spawn_live_tail(w: &Workload) -> Result<Child, String> {
        if w.id.starts_with("demo-") {
            return Err("Live tail requires a real Docker, K8s, or Systemd workload".into());
        }
        let mut cmd = match w.source.as_str() {
            "Docker" => {
                let mut c = Command::new("docker");
                c.args(["logs", "-f", "--tail", "100", &w.id]);
                c
            }
            "K8s" => {
                let mut c = Command::new("kubectl");
                c.args(["logs", "-f", "-n", &w.namespace, &w.name, "--tail=100"]);
                c
            }
            "Systemd" => {
                let mut c = Command::new("journalctl");
                c.args(["-f", "-u", &w.name, "-n", "100", "--no-pager"]);
                c
            }
            _ => return Err("Unsupported workload source".into()),
        };
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to start live tail: {e}"))
    }
}

pub mod logs {
    use regex::Regex;
    use serde_json::Value;
    use std::cmp::Reverse;
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Severity {
        All,
        Error,
        Warn,
        Info,
    }

    #[derive(Clone, Debug)]
    pub struct LogLine {
        pub line_no: usize,
        pub level: Severity,
        pub text: String,
    }

    #[derive(Default)]
    pub struct LogStore {
        pub source_label: String,
        pub lines: Vec<LogLine>,
        pub error_buckets: [usize; 24],
        pub top_errors: Vec<(String, usize)>,
        pub error_count: usize,
        pub warn_count: usize,
    }

    fn classify_line(line: &str) -> Severity {
        let upper = line.to_uppercase();
        if upper.contains("ERROR")
            || upper.contains("FATAL")
            || upper.contains("PANIC")
            || upper.contains("OOMKILLED")
            || upper.contains("EXCEPTION")
        {
            Severity::Error
        } else if upper.contains("WARN") {
            Severity::Warn
        } else {
            Severity::Info
        }
    }

    pub fn format_log_text(raw: &str, pretty_json: bool) -> String {
        if !pretty_json {
            return raw.to_string();
        }
        let trimmed = raw.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
                let mut parts = Vec::new();
                for (k, v) in map {
                    let val = match v {
                        Value::String(s) => s,
                        other => other.to_string(),
                    };
                    parts.push(format!("{k}={val}"));
                }
                return parts.join("  ");
            }
        }
        raw.to_string()
    }

    impl LogStore {
        pub fn clear(&mut self, label: impl Into<String>) {
            self.source_label = label.into();
            self.lines.clear();
            self.error_buckets = [0; 24];
            self.top_errors.clear();
            self.error_count = 0;
            self.warn_count = 0;
        }

        pub fn load_text(&mut self, label: impl Into<String>, raw: &str) {
            self.clear(label);
            let raw_lines: Vec<&str> = raw.lines().collect();
            for (i, line) in raw_lines.iter().enumerate() {
                let level = classify_line(line);
                if level == Severity::Error {
                    self.error_count += 1;
                } else if level == Severity::Warn {
                    self.warn_count += 1;
                }
                self.lines.push(LogLine {
                    line_no: i + 1,
                    level,
                    text: (*line).to_string(),
                });
            }
            self.rebuild_analytics();
        }

        pub fn append_line(&mut self, line: &str) {
            let level = classify_line(line);
            if level == Severity::Error {
                self.error_count += 1;
            } else if level == Severity::Warn {
                self.warn_count += 1;
            }
            let line_no = self.lines.len() + 1;
            self.lines.push(LogLine {
                line_no,
                level,
                text: line.to_string(),
            });
            if self.lines.len() % 10 == 0 || level == Severity::Error {
                self.rebuild_analytics();
            }
        }

        pub fn rebuild_analytics(&mut self) {
            self.error_buckets = [0; 24];
            let total = self.lines.len().max(1);
            let mut pattern_counts: HashMap<String, usize> = HashMap::new();
            let num_re = Regex::new(r"\b\d+\b").ok();

            for (i, l) in self.lines.iter().enumerate() {
                if l.level == Severity::Error {
                    let bucket = (i * 24 / total).min(23);
                    self.error_buckets[bucket] += 1;
                    let norm = if let Some(ref re) = num_re {
                        re.replace_all(&l.text, "<N>").to_string()
                    } else {
                        l.text.clone()
                    };
                    let key: String = norm.chars().take(90).collect();
                    *pattern_counts.entry(key).or_insert(0) += 1;
                }
            }
            let mut sorted: Vec<(String, usize)> = pattern_counts.into_iter().collect();
            sorted.sort_by_key(|a| Reverse(a.1));
            sorted.truncate(6);
            self.top_errors = sorted;
        }

        pub fn bucket_start_index(&self, bucket: usize) -> usize {
            let total = self.lines.len();
            if total == 0 {
                return 0;
            }
            (bucket.min(23) * total) / 24
        }

        pub fn load_file(&mut self, path: &str) -> Result<(), String> {
            let content =
                fs::read_to_string(path).map_err(|e| format!("Failed to read {path}: {e}"))?;
            self.load_text(path, &content);
            Ok(())
        }

        pub fn filtered(&self, min_sev: Severity, query: &str) -> Vec<&LogLine> {
            let q = query.trim();
            let re = if !q.is_empty() {
                Regex::new(&format!("(?i){q}")).ok()
            } else {
                None
            };
            let q_lower = q.to_lowercase();
            self.lines
                .iter()
                .filter(|l| {
                    let sev_ok = match min_sev {
                        Severity::All => true,
                        Severity::Error => l.level == Severity::Error,
                        Severity::Warn => l.level == Severity::Warn || l.level == Severity::Error,
                        Severity::Info => l.level == Severity::Info,
                    };
                    if !sev_ok {
                        return false;
                    }
                    if q.is_empty() {
                        return true;
                    }
                    if let Some(ref r) = re {
                        r.is_match(&l.text)
                    } else {
                        l.text.to_lowercase().contains(&q_lower)
                    }
                })
                .collect()
        }

        pub fn export_rca_markdown(&self) -> Result<PathBuf, String> {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".into());
            let out_path = PathBuf::from(home).join("opsdeck-rca.md");
            let mut md = String::new();
            md.push_str("# Incident Root Cause Analysis (RCA)\n\n");
            md.push_str(&format!("- **Source:** `{}`\n", self.source_label));
            md.push_str(&format!("- **Total Lines Analyzed:** {}\n", self.lines.len()));
            md.push_str(&format!(
                "- **Errors:** {} | **Warnings:** {}\n\n",
                self.error_count, self.warn_count
            ));
            md.push_str("## Top Recurring Error Signatures\n\n");
            if self.top_errors.is_empty() {
                md.push_str("_No error signatures detected._\n\n");
            } else {
                for (sig, count) in &self.top_errors {
                    md.push_str(&format!("- **({count}x)** `{sig}`\n"));
                }
                md.push('\n');
            }
            md.push_str("## Key Error Excerpts\n\n```log\n");
            for l in self.lines.iter().filter(|l| l.level == Severity::Error).take(25) {
                md.push_str(&format!("L{}: {}\n", l.line_no, l.text));
            }
            md.push_str("```\n");
            fs::write(&out_path, md).map_err(|e| format!("Write failed: {e}"))?;
            Ok(out_path)
        }
    }

    pub fn sample_incident_log() -> String {
        [
            r#"{"ts":"2026-12-28T21:10:01Z","level":"INFO","svc":"payments-api","msg":"listening on :8080","workers":4}"#,
            r#"{"ts":"2026-12-28T21:10:02Z","level":"INFO","svc":"payments-api","msg":"connected to postgres-primary","pool":20}"#,
            "2026-12-28T21:10:08Z INFO  GET /healthz 200 OK 2ms",
            r#"{"ts":"2026-12-28T21:10:15Z","level":"WARN","svc":"payments-api","msg":"upstream latency elevated","latency_ms":840}"#,
            "2026-12-28T21:10:18Z WARN  db connection pool saturation 18/20 active",
            r#"{"ts":"2026-12-28T21:10:21Z","level":"ERROR","svc":"payments-api","err":"dial tcp 10.244.2.18:5432: i/o timeout","retry":1}"#,
            r#"{"ts":"2026-12-28T21:10:23Z","level":"ERROR","svc":"payments-api","err":"dial tcp 10.244.2.18:5432: i/o timeout","retry":2}"#,
            r#"{"ts":"2026-12-28T21:10:25Z","level":"ERROR","svc":"payments-api","err":"dial tcp 10.244.2.18:5432: i/o timeout","retry":3}"#,
            "2026-12-28T21:10:26Z WARN  memory usage at 492Mi / 512Mi limit (96%)",
            "2026-12-28T21:10:27Z ERROR OOMKilled: container exceeded memory limit 512Mi (exit code 137)",
            "2026-12-28T21:10:31Z INFO  kubelet restarting container payments-api (backoff 10s)",
            r#"{"ts":"2026-12-28T21:10:42Z","level":"ERROR","svc":"payments-api","err":"dial tcp 10.244.2.18:5432: i/o timeout","retry":1}"#,
            "2026-12-28T21:10:45Z ERROR readinessProbe failed: HTTP 503 Service Unavailable",
        ]
        .join("\n")
    }
}

pub mod preflight {
    use regex::Regex;
    use std::fs;
    use walkdir::WalkDir;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Risk {
        High,
        Medium,
        Low,
    }

    #[derive(Clone, Debug)]
    pub struct Finding {
        pub risk: Risk,
        pub file: String,
        pub line: usize,
        pub rule: String,
        pub message: String,
    }

    pub fn scan_dir(root: &str) -> Result<Vec<Finding>, String> {
        let mut findings = Vec::new();
        let secret_re = Regex::new(
            r#"(?i)(AKIA[0-9A-Z]{16}|(password|secret|api_key|token)\s*[:=]\s*["'][^"'\s]{6,}["'])"#,
        )
        .map_err(|e| e.to_string())?;
        let latest_re = Regex::new(r"(?i)(image:\s*\S+:latest|FROM\s+\S+:latest)").unwrap();
        let unpinned_action_re = Regex::new(r"(?i)uses:\s*[\w\-./]+@(main|master)\b").unwrap();

        let walker = WalkDir::new(root)
            .max_depth(6)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                name != ".git"
                    && name != "target"
                    && name != "node_modules"
                    && name != ".terraform"
            });

        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let fname = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let rel = path.display().to_string();

            let is_tf = ext == "tf";
            let is_yaml = ext == "yaml" || ext == "yml";
            let is_docker = fname.starts_with("Dockerfile");
            let is_ci = is_yaml
                && (rel.contains(".github/workflows")
                    || rel.contains(".github\\workflows")
                    || fname.contains("azure-pipelines")
                    || fname.contains("gitlab-ci"));

            if !is_tf && !is_yaml && !is_docker {
                continue;
            }
            let Ok(content) = fs::read_to_string(path) else { continue };

            for (idx, line) in content.lines().enumerate() {
                let ln = idx + 1;
                let trimmed = line.trim_start();
                if trimmed.starts_with('#') || trimmed.starts_with("//") {
                    continue;
                }
                if secret_re.is_match(line) {
                    findings.push(Finding {
                        risk: Risk::High,
                        file: rel.clone(),
                        line: ln,
                        rule: "SEC-001".into(),
                        message: "Possible hardcoded credential or secret detected".into(),
                    });
                }
                if latest_re.is_match(line) {
                    findings.push(Finding {
                        risk: Risk::Medium,
                        file: rel.clone(),
                        line: ln,
                        rule: "IMG-001".into(),
                        message: "Unpinned ':latest' container image tag".into(),
                    });
                }
                if is_tf {
                    if line.contains("0.0.0.0/0") {
                        findings.push(Finding {
                            risk: Risk::High,
                            file: rel.clone(),
                            line: ln,
                            rule: "TF-NET-001".into(),
                            message: "Open CIDR 0.0.0.0/0 — verify ingress restriction".into(),
                        });
                    }
                    if line.contains("encrypted = false") || line.contains("storage_encrypted = false") {
                        findings.push(Finding {
                            risk: Risk::High,
                            file: rel.clone(),
                            line: ln,
                            rule: "TF-ENC-001".into(),
                            message: "Storage encryption explicitly disabled".into(),
                        });
                    }
                    if line.contains("publicly_accessible = true") || line.contains("public-read") {
                        findings.push(Finding {
                            risk: Risk::High,
                            file: rel.clone(),
                            line: ln,
                            rule: "TF-PUB-001".into(),
                            message: "Resource exposed with public access enabled".into(),
                        });
                    }
                }
                if is_yaml {
                    if line.contains("privileged: true") {
                        findings.push(Finding {
                            risk: Risk::High,
                            file: rel.clone(),
                            line: ln,
                            rule: "K8S-SEC-002".into(),
                            message: "Container running with privileged: true".into(),
                        });
                    }
                    if line.contains("runAsUser: 0") {
                        findings.push(Finding {
                            risk: Risk::Medium,
                            file: rel.clone(),
                            line: ln,
                            rule: "K8S-SEC-003".into(),
                            message: "Pod securityContext explicitly sets runAsUser: 0 (root)".into(),
                        });
                    }
                }
                if is_ci {
                    if unpinned_action_re.is_match(line) {
                        findings.push(Finding {
                            risk: Risk::Medium,
                            file: rel.clone(),
                            line: ln,
                            rule: "CI-SEC-001".into(),
                            message: "CI action pinned to mutable branch (@main/@master) instead of SHA/tag".into(),
                        });
                    }
                    if line.contains("pull_request_target") {
                        findings.push(Finding {
                            risk: Risk::High,
                            file: rel.clone(),
                            line: ln,
                            rule: "CI-SEC-002".into(),
                            message: "Workflow uses pull_request_target — verify untrusted code is not checked out".into(),
                        });
                    }
                }
            }

            if is_yaml && (content.contains("kind: Deployment") || content.contains("kind: Pod")) {
                if !content.contains("limits:") {
                    findings.push(Finding {
                        risk: Risk::Medium,
                        file: rel.clone(),
                        line: 1,
                        rule: "K8S-RES-001".into(),
                        message: "Workload missing CPU/memory resources.limits".into(),
                    });
                }
                if !content.contains("readinessProbe:") && !content.contains("livenessProbe:") {
                    findings.push(Finding {
                        risk: Risk::Low,
                        file: rel.clone(),
                        line: 1,
                        rule: "K8S-OPS-001".into(),
                        message: "Workload missing readinessProbe / livenessProbe".into(),
                    });
                }
            }

            if is_docker && !content.lines().any(|l| l.trim_start().starts_with("USER ")) {
                findings.push(Finding {
                    risk: Risk::Medium,
                    file: rel,
                    line: 1,
                    rule: "DOC-SEC-001".into(),
                    message: "Dockerfile has no USER instruction (runs as root)".into(),
                });
            }
        }

        findings.sort_by_key(|f| match f.risk {
            Risk::High => 0,
            Risk::Medium => 1,
            Risk::Low => 2,
        });
        Ok(findings)
    }

    pub fn run_headless(dir: &str) -> i32 {
        match scan_dir(dir) {
            Ok(findings) => {
                let high = findings.iter().filter(|f| f.risk == Risk::High).count();
                let med = findings.iter().filter(|f| f.risk == Risk::Medium).count();
                let low = findings.iter().filter(|f| f.risk == Risk::Low).count();

                println!("OpsDeck Preflight Scan: {dir}");
                println!("Summary: {high} HIGH | {med} MEDIUM | {low} LOW\n");
                for f in &findings {
                    let tag = match f.risk {
                        Risk::High => "HIGH",
                        Risk::Medium => "MED ",
                        Risk::Low => "LOW ",
                    };
                    println!("[{tag}] {:<11} {} ({}:{})", f.rule, f.message, f.file, f.line);
                }
                if high > 0 { 1 } else { 0 }
            }
            Err(e) => {
                eprintln!("OpsDeck Preflight error: {e}");
                2
            }
        }
    }
}

pub mod drills {
    use std::collections::HashMap;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;

    #[derive(Clone, Debug)]
    pub struct DrillScenario {
        pub id: &'static str,
        pub title: &'static str,
        pub category: &'static str,
        pub symptom: &'static str,
        pub workspace: &'static str,
        pub hint_networking: &'static str,
        pub hint_permissions: &'static str,
        pub hint_capacity_config: &'static str,
    }

    fn drills_base() -> PathBuf {
        std::env::temp_dir().join("opsdeck-drills")
    }

    fn scores_path() -> PathBuf {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| ".".into());
        PathBuf::from(home).join(".config").join("opsdeck").join("scores.json")
    }

    pub fn load_scores() -> HashMap<String, u64> {
        fs::read_to_string(scores_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn record_score(id: &str, secs: u64) -> (u64, bool) {
        let mut scores = load_scores();
        let is_best = match scores.get(id) {
            Some(&prev) => secs < prev,
            None => true,
        };
        if is_best {
            scores.insert(id.to_string(), secs);
            let path = scores_path();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(&scores) {
                let _ = fs::write(path, json);
            }
        }
        (*scores.get(id).unwrap_or(&secs), is_best)
    }

    pub fn all_scenarios() -> Vec<DrillScenario> {
        vec![
            DrillScenario {
                id: "perm-lockout",
                title: "Service Config Permission Lockout",
                category: "Permissions",
                symptom: "App fails on startup with 'Permission denied' reading /tmp/opsdeck-drills/app/service.conf.",
                workspace: "/tmp/opsdeck-drills/app",
                hint_networking: "Networking is unaffected — the failure happens before socket bind.",
                hint_permissions: "Run `ls -la /tmp/opsdeck-drills/app/service.conf`. Notice mode 0000; fix with `chmod 644`.",
                hint_capacity_config: "Do not delete the file — it must still contain `PORT=8080`.",
            },
            DrillScenario {
                id: "stale-lock",
                title: "Stale PID Lockfile Blocking Worker",
                category: "Capacity / Config",
                symptom: "Background worker refuses to boot: 'Another instance is already running (worker.lock present)'.",
                workspace: "/tmp/opsdeck-drills/worker",
                hint_networking: "No ports are in conflict — this is a local filesystem lock.",
                hint_permissions: "File permissions are normal; check the PID inside `worker.lock` with `ps -p`.",
                hint_capacity_config: "PID 999999 does not exist. Remove `worker.lock` while keeping `worker.conf`.",
            },
            DrillScenario {
                id: "bad-upstream",
                title: "Broken Reverse Proxy Upstream",
                category: "Networking",
                symptom: "Nginx returns 502 Bad Gateway. Backend listens on 127.0.0.1:8080, check upstream.conf.",
                workspace: "/tmp/opsdeck-drills/nginx",
                hint_networking: "Inspect `upstream.conf` — it points to port 9999 instead of 8080.",
                hint_permissions: "File is readable/writable by your user.",
                hint_capacity_config: "Also fix the missing trailing semicolon: `server 127.0.0.1:8080;`.",
            },
            DrillScenario {
                id: "log-bloat",
                title: "Log Directory Bloat Cleanup",
                category: "Capacity",
                symptom: "Alert: log directory filled with rotated `.log.old` archives. Clean them without touching `current.log`.",
                workspace: "/tmp/opsdeck-drills/varlog",
                hint_networking: "Not a network issue.",
                hint_permissions: "Your user owns all files in the drill log directory.",
                hint_capacity_config: "Remove all `*.log.old` files and keep `current.log`.",
            },
            DrillScenario {
                id: "docker-oom",
                title: "Docker Container OOMKilled (Exit 137)",
                category: "Docker / Capacity",
                symptom: "Container `opsdeck-drill-oom` crashed with Exit 137 under a 32MB memory cap. Recreate it healthy with >= 64MB memory.",
                workspace: "docker inspect opsdeck-drill-oom",
                hint_networking: "Not a network issue — check State.OOMKilled in `docker inspect opsdeck-drill-oom`.",
                hint_permissions: "Ensure your user can run `docker` commands.",
                hint_capacity_config: "Run: `docker rm -f opsdeck-drill-oom && docker run -d --name opsdeck-drill-oom --memory=128m alpine sleep 300`.",
            },
            DrillScenario {
                id: "docker-crash",
                title: "Docker CrashLoop Bad Command",
                category: "Docker / Config",
                symptom: "Container `opsdeck-drill-api` exited immediately with exit code 1 due to a broken startup command. Bring it up running.",
                workspace: "docker logs opsdeck-drill-api",
                hint_networking: "Container dies before binding any port.",
                hint_permissions: "Check `docker logs opsdeck-drill-api` for the startup error.",
                hint_capacity_config: "Run: `docker rm -f opsdeck-drill-api && docker run -d --name opsdeck-drill-api alpine sleep 300`.",
            },
        ]
    }

    pub fn start_drill(id: &str) -> Result<String, String> {
        let base = drills_base();
        match id {
            "perm-lockout" => {
                #[cfg(unix)]
                {
                    let dir = base.join("app");
                    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    let file = dir.join("service.conf");
                    let _ = fs::set_permissions(&file, fs::Permissions::from_mode(0o644));
                    fs::write(&file, "PORT=8080\nENV=production\n").map_err(|e| e.to_string())?;
                    fs::set_permissions(&file, fs::Permissions::from_mode(0o000))
                        .map_err(|e| e.to_string())?;
                    Ok(format!("Incident active in {} — open a terminal and fix it!", dir.display()))
                }
                #[cfg(not(unix))]
                {
                    let _ = base;
                    Err("perm-lockout drill requires Linux/macOS POSIX permissions".into())
                }
            }
            "stale-lock" => {
                let dir = base.join("worker");
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                fs::write(dir.join("worker.conf"), "CONCURRENCY=4\n").map_err(|e| e.to_string())?;
                fs::write(dir.join("worker.lock"), "999999\n").map_err(|e| e.to_string())?;
                Ok(format!("Incident active in {} — diagnose and resolve!", dir.display()))
            }
            "bad-upstream" => {
                let dir = base.join("nginx");
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                fs::write(
                    dir.join("upstream.conf"),
                    "upstream app_backend {\n    server 127.0.0.1:9999\n}\n",
                )
                .map_err(|e| e.to_string())?;
                Ok(format!("Incident active in {} — fix upstream.conf!", dir.display()))
            }
            "log-bloat" => {
                let dir = base.join("varlog");
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                fs::write(dir.join("current.log"), "INFO active stream\n").map_err(|e| e.to_string())?;
                for i in 1..=6 {
                    fs::write(dir.join(format!("app-{i}.log.old")), "OLD ARCHIVE\n")
                        .map_err(|e| e.to_string())?;
                }
                Ok(format!("Incident active in {} — reclaim space safely!", dir.display()))
            }
            "docker-oom" => {
                let _ = Command::new("docker").args(["rm", "-f", "opsdeck-drill-oom"]).output();
                let out = Command::new("docker")
                    .args([
                        "run",
                        "-d",
                        "--name",
                        "opsdeck-drill-oom",
                        "--memory=32m",
                        "--memory-swap=32m",
                        "alpine",
                        "sh",
                        "-c",
                        "dd if=/dev/zero of=/dev/shm/fill bs=1M count=64",
                    ])
                    .output()
                    .map_err(|_| "Docker is not installed or daemon is not running".to_string())?;
                if !out.status.success() {
                    return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
                }
                Ok("Container `opsdeck-drill-oom` launched under 32MB cap — check Triage or `docker inspect`!".into())
            }
            "docker-crash" => {
                let _ = Command::new("docker").args(["rm", "-f", "opsdeck-drill-api"]).output();
                let out = Command::new("docker")
                    .args([
                        "run",
                        "-d",
                        "--name",
                        "opsdeck-drill-api",
                        "alpine",
                        "sh",
                        "-c",
                        "echo 'FATAL: missing config /etc/app/config.yaml' >&2; exit 1",
                    ])
                    .output()
                    .map_err(|_| "Docker is not installed or daemon is not running".to_string())?;
                if !out.status.success() {
                    return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
                }
                Ok("Container `opsdeck-drill-api` crashed — check Triage & Logs, then bring it up healthy!".into())
            }
            _ => Err("Unknown drill ID".into()),
        }
    }

    pub fn verify_drill(id: &str) -> Result<String, String> {
        let base = drills_base();
        match id {
            "perm-lockout" => {
                let file = base.join("app").join("service.conf");
                let content = fs::read_to_string(&file)
                    .map_err(|_| "Still unreadable! service.conf cannot be opened.".to_string())?;
                if content.contains("PORT=8080") {
                    Ok("PASS: service.conf is readable and PORT=8080 is intact.".into())
                } else {
                    Err("File is readable, but PORT=8080 is missing.".into())
                }
            }
            "stale-lock" => {
                let dir = base.join("worker");
                if dir.join("worker.lock").exists() {
                    return Err("worker.lock still exists and is blocking startup.".into());
                }
                if !dir.join("worker.conf").exists() {
                    return Err("worker.conf was deleted! Restore it.".into());
                }
                Ok("PASS: Stale lockfile cleared and worker.conf is intact.".into())
            }
            "bad-upstream" => {
                let content = fs::read_to_string(base.join("nginx").join("upstream.conf"))
                    .map_err(|_| "upstream.conf not found.".to_string())?;
                if content.contains("127.0.0.1:8080;") {
                    Ok("PASS: upstream.conf points to 127.0.0.1:8080; with valid syntax.".into())
                } else {
                    Err("upstream.conf still does not contain `127.0.0.1:8080;`.".into())
                }
            }
            "log-bloat" => {
                let dir = base.join("varlog");
                if !dir.join("current.log").exists() {
                    return Err("current.log was deleted!".into());
                }
                let old_left = fs::read_dir(&dir)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".log.old"))
                    .count();
                if old_left > 0 {
                    Err(format!("{old_left} `.log.old` archive files still remain."))
                } else {
                    Ok("PASS: All old log archives cleaned while keeping current.log.".into())
                }
            }
            "docker-oom" => {
                let out = Command::new("docker")
                    .args(["inspect", "-f", "{{.State.Running}} {{.HostConfig.Memory}}", "opsdeck-drill-oom"])
                    .output()
                    .map_err(|_| "Docker command failed".to_string())?;
                let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let mut parts = txt.split_whitespace();
                let running = parts.next() == Some("true");
                let mem: u64 = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
                if running && (mem == 0 || mem >= 64 * 1024 * 1024) {
                    Ok("PASS: opsdeck-drill-oom is running stably with sufficient memory.".into())
                } else {
                    Err("Still failing: opsdeck-drill-oom must be running with >= 64MB memory.".into())
                }
            }
            "docker-crash" => {
                let out = Command::new("docker")
                    .args(["inspect", "-f", "{{.State.Running}}", "opsdeck-drill-api"])
                    .output()
                    .map_err(|_| "Docker command failed".to_string())?;
                if String::from_utf8_lossy(&out.stdout).trim() == "true" {
                    Ok("PASS: opsdeck-drill-api is up and running!".into())
                } else {
                    Err("Still stopped: opsdeck-drill-api is not running.".into())
                }
            }
            _ => Err("Unknown drill ID".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::logs::{LogStore, Severity};
    use super::preflight::{scan_dir, Risk};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("opsdeck_test_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn log_store_counts_and_deduplicates_errors() {
        let mut store = LogStore::default();
        store.load_text(
            "test.log",
            "INFO boot ok\nWARN slow query\nERROR dial tcp 10.0.0.1:5432 timeout\nERROR dial tcp 10.0.0.2:5432 timeout\n",
        );
        assert_eq!(store.error_count, 2);
        assert_eq!(store.warn_count, 1);
        assert_eq!(store.filtered(Severity::Error, "").len(), 2);
        assert!(!store.top_errors.is_empty());
        assert_eq!(store.top_errors[0].1, 2);
    }

    #[test]
    fn preflight_flags_high_and_medium_risks() {
        let dir = temp_dir("preflight");
        fs::write(
            dir.join("main.tf"),
            "resource \"aws_db_instance\" \"db\" {\n  encrypted = false\n  publicly_accessible = true\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("Dockerfile"),
            "FROM ubuntu:latest\nCMD [\"sleep\", \"10\"]\n",
        )
        .unwrap();

        let findings = scan_dir(dir.to_str().unwrap()).unwrap();
        assert!(findings.iter().any(|f| f.risk == Risk::High && f.rule == "TF-ENC-001"));
        assert!(findings.iter().any(|f| f.risk == Risk::High && f.rule == "TF-PUB-001"));
        assert!(findings.iter().any(|f| f.risk == Risk::Medium && f.rule == "IMG-001"));
        assert!(findings.iter().any(|f| f.risk == Risk::Medium && f.rule == "DOC-SEC-001"));

        let _ = fs::remove_dir_all(dir);
    }
}
