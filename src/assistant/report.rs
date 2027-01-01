use crate::language::text as tr;

pub(crate) const COLLECT: &str = r#"
export LC_ALL=C
{
awk '{print "load", $1, $2, $3}' /proc/loadavg
awk '/^MemTotal:/ {t=$2} /^MemAvailable:/ {a=$2} END {if (t && a) print "memory", int(a/1024), int(t/1024)}' /proc/meminfo
df -Pk / | awk 'NR==2 && $2 > 0 {print "disk",int($4/1024),int($2/1024)}'
if result=$(docker --host unix:///var/run/docker.sock ps -a --no-trunc --format '{{.State}} {{.ID}} {{.Status}}'); then
    printf '%s\n' "$result" | awk 'NF {total++; if ($1=="running") running++}
    $1=="exited" && $4 ~ /^\([1-9][0-9]*\)$/ && n++ < 10 {print "exited", $2}
    $1=="running" && $NF=="(unhealthy)" && n++ < 10 {print "unhealthy", $2}
    END {print "docker", running+0, total+0}'
fi
if result=$(systemctl list-units --type=service --no-pager --plain --no-legend --all); then
    printf '%s\n' "$result" | awk 'NF {total++; if ($3=="failed" && ++failed<=10) print "failed",$1} END {print "services", failed+0, total+0}'
fi
if result=$(journalctl -p err --since '1 hour ago' -n 1000 -q --no-pager -o short-unix); then
    printf '%s\n' "$result" | awk '/^[0-9]+\./ {n++; line=tolower($0); if (line~/out of memory|oom-kill/) oom++; if(line~/no space left on device/) space++; if(line~/timed out|timeout/) timeout++} END {print "errors", n+0; print "patterns", oom+0,space+0,timeout+0}'
fi
for dir in . /var/www/* /opt/*; do
    [ -d "$dir" ] || continue
    [ ! -f "$dir/package.json" ] || echo node
    [ ! -f "$dir/pyproject.toml" ] || echo python
    [ ! -f "$dir/Cargo.toml" ] || echo rust
    [ ! -f "$dir/go.mod" ] || echo go
    [ ! -f "$dir/composer.json" ] || echo php
    [ ! -f "$dir/pom.xml" ] || echo java
done
} 2>/dev/null
exit 0
"#;

pub const SOURCES: [&str; 5] = ["Metrics", "Docker", "Services", "Logs", "Projects"];

pub const PRESETS: [(&str, &str); 3] = [
    (
        "General diagnostics",
        "What needs attention on this server? What should I check first?",
    ),
    (
        "Server load",
        "What could limit performance? How can I check it?",
    ),
    (
        "Application failures",
        "What might have caused the failure? Check the services, containers and error count.",
    ),
];

pub const EXAMPLES: [(&str, &str); 3] = [
    (
        "SSH login failed",
        "SSH refuses my login. What should I check?",
    ),
    (
        "Docker",
        "How do I find out why a container keeps restarting?",
    ),
    (
        "Slow SFTP",
        "How do I find the cause of slow SFTP transfers?",
    ),
];

#[derive(Clone)]
pub struct Recovery {
    observed: std::time::Instant,
    command: String,
    pub result: Option<bool>,
    pub selected: bool,
    pub advice: &'static str,
}

impl Recovery {
    fn new(status: &str, target: &str) -> Option<Self> {
        let docker = "docker --host unix:///var/run/docker.sock";
        let command = match status {
            "failed"
                if target.len() <= 160
                    && target.ends_with(".service")
                    && target.as_bytes().first()?.is_ascii_alphanumeric()
                    && target.bytes().all(|b| b.is_ascii_alphanumeric() || b"._@:-".contains(&b)) =>
            {
                format!("systemctl is-failed --quiet {target} && systemctl --no-ask-password start {target} && systemctl is-active --quiet {target}")
            }
            "exited" | "unhealthy" if target.len() == 64 && target.bytes().all(|b| b.is_ascii_hexdigit()) => {
                if status == "exited" {
                    format!("test \"$({docker} inspect -f '{{{{.State.Status}}}}' {target})\" = exited && {docker} start {target} && test \"$({docker} inspect -f '{{{{.State.Running}}}}' {target})\" = true")
                } else {
                    format!("test \"$({docker} inspect -f '{{{{.State.Health.Status}}}}' {target})\" = unhealthy && {docker} restart {target} && test \"$({docker} inspect -f '{{{{.State.Health.Status}}}}' {target})\" = healthy")
                }
            }
            _ => return None,
        };
        Some(Self {
            observed: std::time::Instant::now(),
            command,
            result: None,selected:false,
            advice:match status{
                "failed"=>tr("Medium risk: start the failed service. Check dependencies first. To undo, stop the same service."),
                "exited"=>tr("Medium risk: start the stopped container. Check its exit logs first. To undo, stop the same container."),
                _=>tr("High risk: restart the unhealthy container. Active requests can be lost. There is no automatic rollback. Restore the previous deployment if needed.")
            },
        })
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn current(&self) -> bool {
        self.observed.elapsed().as_secs() < 300 && self.result.is_none()
    }
}

#[derive(Default)]
pub struct Report {
    pub rows: [String; 5],
    pub recovery: Vec<Recovery>,
    pub selected: [bool; 5],
}

impl Report {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut report = Self::default();
        for line in text.lines() {
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            let number = |s: &str| s.len() <= 12 && s.parse::<u64>().is_ok();
            let (index, value) = match fields.as_slice() {
                ["load", a, b, c]
                    if [a, b, c].iter().all(|v| {
                        v.len() <= 10
                            && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                            && v.parse::<f32>().is_ok()
                    }) =>
                {
                    (0, format!("{}: {a}, {b}, {c}", tr("Load average")))
                }
                ["memory", free, total] if number(free) && number(total) => {
                    (0, format!("{}: {free}/{total} MiB", tr("Available RAM")))
                }
                ["disk", free, total] if number(free) && number(total) => {
                    (0, format!("{}: {free}/{total} MiB", tr("Free space on /")))
                }
                ["docker", running, total] if number(running) && number(total) => (
                    1,
                    format!("{}: {running}/{total}", tr("Running containers")),
                ),
                ["services", failed, total] if number(failed) && number(total) => {
                    (2, format!("{}: {failed}/{total}", tr("Failed services")))
                }
                ["patterns",oom,space,timeout] if [oom,space,timeout].iter().all(|n|number(n)) && [*oom,*space,*timeout]!=["0","0","0"] => (3,format!("OOM: {oom} · ENOSPC: {space} · Timeout: {timeout}")),
                ["errors", n] if number(n) => (
                    3,
                    format!("{}: {n}", tr("Errors in the last hour (up to 1000)")),
                ),
                [tech @ ("node" | "python" | "rust" | "go" | "php" | "java")] => {
                    (4, tech.to_string())
                }
                [status, target] if report.recovery.len() < 20 => {
                    if let Some(step) = Recovery::new(status, target) {
                        report.recovery.push(step);
                    }
                    continue;
                }
                _ => continue,
            };
            let row = &mut report.rows[index];
            if row.split(" · ").any(|s| s == value) || row.len() > 256 {
                continue;
            }
            if !row.is_empty() {
                row.push_str(" · ");
            }
            row.push_str(&value);
            report.selected[index] = true;
        }
        report.selected.contains(&true).then_some(report)
    }

    pub fn summary(&self) -> String {
        let mut text = String::new();
        self.append_to(&mut text);
        text.trim().to_owned()
    }

    pub fn append_to(&self, message: &mut String) {
        for (i, label) in SOURCES.iter().enumerate() {
            if self.selected[i] && !self.rows[i].is_empty() {
                message.push_str(&format!("\n{}: {}", tr(label), self.rows[i]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_targets_stay_local_and_must_match_their_format() {
        let report =
            Report::parse("failed unit.service\nfailed invalid;cmd.service\nfailed --help.service\nexited short\nservices 1 4").unwrap();
        assert_eq!(report.recovery.len(), 1);
        assert!(report.recovery[0].command().contains("start unit.service"));
        assert!(!report.summary().contains("unit.service"));
        let step = Recovery::new("unhealthy", &"a".repeat(64)).unwrap();
        assert!(step.command().contains("{{.State.Health.Status}}"));
    }

    #[test]
    fn only_selected_counters_and_known_technologies_leave_the_report() {
        let mut report = Report::parse("load 1.0 0.1 0\nmemory 1200 4096\nservices 1 4\nnode\nnode\nerrors 2\nerrors password\ndocker id user\n/home/user/app").unwrap();
        report.selected[2] = false;
        let mut message = String::new();
        report.append_to(&mut message);
        assert!(message.contains("1200/4096"));
        assert!(report.selected[3] && report.rows[3].ends_with(": 2"));
        assert!(message.contains(&report.rows[3]));
        assert!(!message.contains("1/4"));
        assert_eq!(message.matches("node").count(), 1);
        assert!(!message.contains("user") && !message.contains("password"));
        assert!(Report::parse("untrusted response").is_none());
    }
}
