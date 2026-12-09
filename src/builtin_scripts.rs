//! The built-in script catalog: useful read-only commands that can be selected at
//! deploy time instead of writing a `services.toml`.
//!
//! Everything here is deliberately read-only. Some entries need software that is not
//! on every box (systemd, Docker, `ss`); their commands carry their own fallback text,
//! so selecting one on a minimal host shows a helpful message rather than a blank panel.

use crate::scripts::ScriptService;

/// One selectable command. `id` is the stable name used by
/// `--scripts` / `SPLASH_SCRIPTS` / `splash-config.toml`, and in `/_splash/run/<id>`.
pub(crate) struct BuiltinScript {
    pub id: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub icon: &'static str,
    pub group: &'static str,
    pub command: &'static str,
    pub timeout_secs: u64,
}

impl BuiltinScript {
    pub(crate) fn to_service(&self) -> ScriptService {
        ScriptService {
            id: self.id.to_string(),
            name: self.name.to_string(),
            desc: self.desc.to_string(),
            icon: self.icon.to_string(),
            group: self.group.to_string(),
            command: self.command.to_string(),
            timeout_secs: self.timeout_secs,
            max_bytes: crate::scripts::DEFAULT_MAX_BYTES,
            cwd: None,
            enabled: true,
        }
    }
}

/// The catalog, roughly cheapest-first within each group.
pub(crate) const ALL: &[BuiltinScript] = &[
    BuiltinScript {
        id: "disk-usage",
        name: "Disk usage",
        desc: "Filesystem capacity in human units",
        icon: "💾",
        group: "System",
        command: r#"printf "\033[1;36mDisk usage\033[0m\n"; df -h"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "memory",
        name: "Memory",
        desc: "RAM and swap in human units",
        icon: "🧠",
        group: "System",
        command: r#"printf "\033[1;35mMemory\033[0m\n"; free -h"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "kernel",
        name: "Kernel",
        desc: "Kernel release and architecture",
        icon: "🐧",
        group: "System",
        command: r#"printf "\033[1;33mKernel\033[0m\n"; uname -a"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "uptime-load",
        name: "Uptime & load",
        desc: "How long it has been up, and the load averages",
        icon: "⏱️",
        group: "System",
        command: r#"printf "\033[1;32mUptime and load\033[0m\n"; uptime; printf "\n"; cat /proc/loadavg"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "cpu-info",
        name: "CPU",
        desc: "Core count and processor model",
        icon: "🖥️",
        group: "System",
        command: r#"printf "\033[1;34mCPU\033[0m\n"; printf "cores: "; nproc; grep -m1 'model name' /proc/cpuinfo 2>/dev/null || true"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "inodes",
        name: "Inodes",
        desc: "Inode usage — full inodes look like a full disk",
        icon: "🧮",
        group: "System",
        command: r#"printf "\033[1;36mInode usage\033[0m\n"; df -i"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "top-processes",
        name: "Top processes",
        desc: "The busiest processes by CPU and memory",
        icon: "📊",
        group: "System",
        command: r#"printf "\033[1;35mTop processes by CPU\033[0m\n"; ps -eo pid,comm,%cpu,%mem --sort=-%cpu | head -15"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "reboot-required",
        name: "Reboot required",
        desc: "Whether the package manager is waiting for a reboot",
        icon: "🔁",
        group: "System",
        command: r#"if [ -f /var/run/reboot-required ]; then printf "\033[1;33mReboot required\033[0m\n"; cat /var/run/reboot-required.pkgs 2>/dev/null; else printf "\033[1;32mNo reboot required\033[0m\n"; fi"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "listening-ports",
        name: "Listening ports",
        desc: "Sockets and the processes behind them",
        icon: "🔌",
        group: "Network",
        command: r#"printf "\033[1;34mListening ports\033[0m\n"; ss -ltnp 2>/dev/null || netstat -ltnp 2>/dev/null || echo "neither ss nor netstat is installed""#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "interfaces",
        name: "Interfaces",
        desc: "Network interfaces and their addresses",
        icon: "🌐",
        group: "Network",
        command: r#"printf "\033[1;34mNetwork interfaces\033[0m\n"; ip -brief addr 2>/dev/null || cat /proc/net/dev"#,
        timeout_secs: 10,
    },
    BuiltinScript {
        id: "failed-units",
        name: "Failed units",
        desc: "systemd units in the failed state",
        icon: "⚠️",
        group: "Services",
        command: r#"printf "\033[1;31mFailed systemd units\033[0m\n"; systemctl --failed --no-pager 2>/dev/null || echo "systemd not available""#,
        timeout_secs: 15,
    },
    BuiltinScript {
        id: "journal-errors",
        name: "Journal errors",
        desc: "The last 20 error-level journal entries",
        icon: "📜",
        group: "Services",
        command: r#"printf "\033[1;31mRecent journal errors\033[0m\n"; journalctl -p err -n 20 --no-pager 2>/dev/null || echo "journalctl not available""#,
        timeout_secs: 15,
    },
    BuiltinScript {
        id: "docker-containers",
        name: "Docker containers",
        desc: "Running containers, status and published ports",
        icon: "🐳",
        group: "Services",
        command: r#"printf "\033[1;36mDocker containers\033[0m\n"; docker ps --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}' 2>/dev/null || echo "docker not available""#,
        timeout_secs: 15,
    },
];

pub(crate) fn all() -> &'static [BuiltinScript] {
    ALL
}

/// Match by id, case-insensitively.
pub(crate) fn find(id: &str) -> Option<&'static BuiltinScript> {
    ALL.iter().find(|b| b.id.eq_ignore_ascii_case(id.trim()))
}

/// Expand a selection (`all`, explicit ids, `none`) into catalog entries, in the
/// order they were named, with duplicates removed.
pub(crate) fn expand(selection: &[String]) -> Vec<&'static BuiltinScript> {
    let mut out: Vec<&'static BuiltinScript> = Vec::new();
    let mut seen: std::collections::HashSet<&'static str> = std::collections::HashSet::new();
    for token in selection {
        let token = token.trim();
        if token.is_empty() || token.eq_ignore_ascii_case("none") {
            continue;
        }
        if token.eq_ignore_ascii_case("all") {
            for entry in ALL {
                if seen.insert(entry.id) {
                    out.push(entry);
                }
            }
        } else if let Some(entry) = find(token) {
            if seen.insert(entry.id) {
                out.push(entry);
            }
        }
    }
    out
}

/// Turn a selection into runnable services.
pub(crate) fn resolve(selection: &[String]) -> Vec<ScriptService> {
    expand(selection).into_iter().map(|b| b.to_service()).collect()
}

/// Ids in `selection` that are not in the catalog, for a one-time warning.
pub(crate) fn unknown(selection: &[String]) -> Vec<String> {
    selection
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("all")
                && !s.eq_ignore_ascii_case("none")
                && find(s).is_none()
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_url_safe() {
        let mut seen = std::collections::HashSet::new();
        for entry in ALL {
            assert!(seen.insert(entry.id), "duplicate id {}", entry.id);
            assert!(!entry.name.is_empty());
            assert!(!entry.command.is_empty());
            assert!(
                entry.id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
                "id {} is not URL-safe",
                entry.id
            );
        }
    }

    #[test]
    fn all_expands_the_whole_catalog() {
        let expanded = expand(&["all".to_string()]);
        assert_eq!(expanded.len(), ALL.len());
        assert_eq!(expanded[0].id, "disk-usage");
    }

    #[test]
    fn explicit_ids_come_back_in_order_and_deduplicated() {
        let expanded = expand(&[
            "memory".to_string(),
            "disk-usage".to_string(),
            "memory".to_string(),
        ]);
        let ids: Vec<&str> = expanded.iter().map(|b| b.id).collect();
        assert_eq!(ids, ["memory", "disk-usage"]);
    }

    #[test]
    fn unknown_and_none_are_skipped() {
        assert!(expand(&["nope".to_string()]).is_empty());
        assert!(expand(&["none".to_string()]).is_empty());
        assert_eq!(
            unknown(&["nope".to_string(), "memory".to_string()]),
            vec!["nope".to_string()]
        );
    }

    #[test]
    fn every_builtin_becomes_a_script_card() {
        let service = ALL[0].to_service();
        assert_eq!(service.id, ALL[0].id);
        assert_eq!(service.group, ALL[0].group);
        assert_eq!(service.timeout_secs, ALL[0].timeout_secs);
        assert!(service.enabled);
    }
}
